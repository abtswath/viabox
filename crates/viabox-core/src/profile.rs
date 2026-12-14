use std::{collections::HashSet, path::PathBuf};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    Group, GroupIcon, GroupMember, Id, LOCAL_SOURCE_ID, NetworkSettings, Node, NodeReality,
    NodeTls, NodeTransport, Outbound, OutboundMode, Rule, RuleSet,
    routing::add_builtin_routing,
    sources::{DownloadRoute, RequestHeaders},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Location {
    File(PathBuf),
    Url(String),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionUsage {
    pub upload: u64,
    pub download: u64,
    pub total: Option<u64>,
    pub expires_at_seconds: Option<i64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SubscriptionSource {
    pub id: Id,
    pub name: String,
    pub location: Location,
    pub update_interval_minutes: u32,
    pub download_route: DownloadRoute,
    #[serde(default, skip_serializing_if = "RequestHeaders::is_empty")]
    pub headers: RequestHeaders,
    pub updated_at_ms: Option<i64>,
    pub usage: Option<SubscriptionUsage>,
    #[serde(
        default,
        rename = "downloaded_file_name",
        skip_serializing_if = "Option::is_none"
    )]
    pub file_name: Option<String>,
    #[serde(default)]
    pub nodes: Vec<SubscriptionNode>,
    #[serde(default)]
    pub custom_order: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SubscriptionNode {
    pub id: Id,
    pub original_name: String,
    pub outbound: Value,
    pub present: bool,
    pub hidden: bool,
    pub edited: Option<Node>,
}

impl SubscriptionNode {
    pub fn node(&self, source: Id) -> Node {
        let mut node = self
            .edited
            .clone()
            .unwrap_or_else(|| node_from_outbound(&self.outbound, &self.original_name));
        node.id = self.id;
        node.source = Some(source);
        node
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub settings: NetworkSettings,
    pub local_nodes: Vec<Node>,
    pub subscriptions: Vec<SubscriptionSource>,
    pub groups: Vec<Group>,
    pub rules: Vec<Rule>,
    pub rule_sets: Vec<RuleSet>,
    #[serde(default = "legacy_rule_set_version")]
    pub(crate) rule_set_version: usize,
    pub fallback: Outbound,
    pub mode: OutboundMode,
    pub global_group: Option<Id>,
    pub extension: Value,
    next_id: Id,
    #[serde(skip)]
    reserved: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

// Profiles written before migrations already had the first four presets.
fn legacy_rule_set_version() -> usize {
    1
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            settings: NetworkSettings::default(),
            local_nodes: Vec::new(),
            subscriptions: Vec::new(),
            groups: Vec::new(),
            rules: Vec::new(),
            rule_sets: Vec::new(),
            rule_set_version: crate::routing::RULE_SET_MIGRATIONS.len(),
            fallback: Outbound::Direct,
            mode: OutboundMode::Rule,
            global_group: None,
            extension: json!({}),
            next_id: 1,
            reserved: Default::default(),
        }
    }
}

pub struct BuiltinNames {
    pub hong_kong: &'static str,
    pub taiwan: &'static str,
    pub singapore: &'static str,
    pub japan: &'static str,
    pub us: &'static str,
    pub korea: &'static str,
    pub global: &'static str,
    pub reject_quic: &'static str,
    pub public_ip: &'static str,
    pub google: &'static str,
    pub private_ip: &'static str,
    pub private_domain: &'static str,
    pub dns_ip: &'static str,
    pub dns_domain: &'static str,
    pub cn_ip: &'static str,
    pub cn_domain: &'static str,
    pub google_dns: &'static str,
    pub cn_dns: &'static str,
}

impl Profile {
    pub fn with_defaults(names: &BuiltinNames) -> Result<Self, String> {
        let mut profile = Self::default();
        let mut regions = Vec::new();
        for (name, pattern) in [
            (names.hong_kong, r"\b(?:HK|HKG)\b|Hong[\s_-]*Kong|香港|🇭🇰"),
            (
                names.taiwan,
                r"\b(?:TW|TWN|TPE)\b|Taiwan|Taipei|台湾|台灣|台北|臺灣|臺北|🇹🇼",
            ),
            (
                names.singapore,
                r"\b(?:SG|SGP|SIN)\b|Singapore|新加坡|狮城|獅城|🇸🇬",
            ),
            (
                names.japan,
                r"\b(?:JP|JPN|NRT|HND|KIX)\b|Japan|Tokyo|Osaka|日本|东京|東京|大阪|🇯🇵",
            ),
            (
                names.us,
                r"\b(?:US|USA|LAX|SFO|SEA|JFK)\b|United States|Los Angeles|New York|Seattle|美国|美國|洛杉矶|洛杉磯|🇺🇸",
            ),
            (
                names.korea,
                r"\b(?:KR|KOR|ICN)\b|Korea|Seoul|韩国|韓國|首尔|首爾|🇰🇷",
            ),
        ] {
            let pattern = format!("(?i){pattern}");
            let id = profile.allocate_id()?;
            regions.push(id);
            profile.groups.push(Group {
                id,
                name: name.into(),
                icon: GroupIcon::Globe,
                automatic: false,
                all_sources: true,
                sources: Vec::new(),
                nodes: Vec::new(),
                groups: Vec::new(),
                name_pattern: Some(Regex::new(&pattern).expect("valid region pattern")),
                exclude_pattern: None,
                selected: None,
            });
        }
        let id = profile.allocate_id()?;
        profile.groups.insert(
            0,
            Group {
                id,
                name: names.global.into(),
                icon: GroupIcon::Layers,
                automatic: false,
                all_sources: false,
                sources: Vec::new(),
                nodes: Vec::new(),
                groups: regions,
                name_pattern: None,
                exclude_pattern: None,
                selected: None,
            },
        );
        profile.fallback = Outbound::Group(id);
        profile.global_group = Some(id);
        add_builtin_routing(&mut profile, names)?;
        Ok(profile)
    }

    pub fn allocate_id(&mut self) -> Result<Id, String> {
        let existing = self.largest_id();
        self.allocate_after(existing)
    }

    pub(crate) fn largest_id(&self) -> Id {
        self.ids().max().unwrap_or(LOCAL_SOURCE_ID)
    }

    pub(crate) fn allocate_after(&mut self, existing: Id) -> Result<Id, String> {
        let minimum = self
            .next_id
            .max(existing.checked_add(1).ok_or("ID space exhausted")?);
        let previous = self
            .reserved
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |next| next.max(minimum).checked_add(1),
            )
            .map_err(|_| "ID space exhausted")?;
        let id = previous.max(minimum);
        self.next_id = id + 1;
        Ok(id)
    }

    pub fn nodes(&self) -> Vec<Node> {
        let mut nodes = self.local_nodes.clone();
        for node in &mut nodes {
            node.source = None;
        }
        for source in &self.subscriptions {
            nodes.extend(
                source
                    .nodes
                    .iter()
                    .filter(|node| node.present && !node.hidden)
                    .map(|node| node.node(source.id)),
            );
        }
        nodes
    }

    pub fn set_subscription_node_hidden(&mut self, id: Id, hidden: bool) -> Result<(), String> {
        self.subscription_node_mut(id)?.hidden = hidden;
        Ok(())
    }

    pub fn set_subscription_node_override(
        &mut self,
        id: Id,
        node: Option<Node>,
    ) -> Result<(), String> {
        self.subscription_node_mut(id)?.edited = node;
        Ok(())
    }

    pub(crate) fn normalize_selections(&mut self) {
        let nodes = self.nodes();
        for group in &mut self.groups {
            group.selected = group
                .selected
                .filter(|member| group.choices(&nodes).contains(member));
        }
    }

    pub(crate) fn validate_ids(&self) -> Result<(), String> {
        let mut seen = HashSet::new();
        for id in self.ids() {
            if id == LOCAL_SOURCE_ID || !seen.insert(id) {
                return Err(format!("duplicate or reserved profile ID {id}"));
            }
        }
        Ok(())
    }

    fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.local_nodes
            .iter()
            .map(|node| node.id)
            .chain(self.groups.iter().map(|group| group.id))
            .chain(self.rules.iter().map(|rule| rule.id))
            .chain(self.rule_sets.iter().map(|set| set.id))
            .chain(self.subscriptions.iter().flat_map(|source| {
                std::iter::once(source.id).chain(source.nodes.iter().map(|node| node.id))
            }))
    }

    fn subscription_node_mut(&mut self, id: Id) -> Result<&mut SubscriptionNode, String> {
        self.subscriptions
            .iter_mut()
            .flat_map(|source| &mut source.nodes)
            .find(|node| node.id == id)
            .ok_or_else(|| "subscription node does not exist".into())
    }
}

pub fn member_tag(member: GroupMember) -> String {
    match member {
        GroupMember::Node(id) => format!("node-{id}"),
        GroupMember::Group(id) => format!("group-{id}"),
    }
}

pub(crate) fn node_from_outbound(outbound: &Value, name: &str) -> Node {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let transport = match outbound["transport"]["type"].as_str() {
        Some("ws") => Some(NodeTransport::WebSocket {
            path: text(&outbound["transport"]["path"]),
            host: text(&outbound["transport"]["headers"]["Host"]),
        }),
        Some("grpc") => Some(NodeTransport::Grpc {
            service_name: text(&outbound["transport"]["service_name"]),
        }),
        _ => None,
    };
    let tls = &outbound["tls"];
    Node {
        id: 0,
        name: name.to_owned(),
        protocol: text(&outbound["type"]),
        server: text(&outbound["server"]),
        port: outbound["server_port"]
            .as_u64()
            .and_then(|port| port.try_into().ok())
            .unwrap_or(0),
        credential: outbound["uuid"]
            .as_str()
            .or_else(|| outbound["password"].as_str())
            .unwrap_or_default()
            .to_owned(),
        cipher: outbound["method"]
            .as_str()
            .or_else(|| outbound["security"].as_str())
            .unwrap_or_default()
            .to_owned(),
        flow: text(&outbound["flow"]),
        tls: (tls["enabled"] == true).then(|| NodeTls {
            server_name: text(&tls["server_name"]),
            insecure: tls["insecure"] == true,
            fingerprint: text(&tls["utls"]["fingerprint"]),
            reality: (tls["reality"]["enabled"] == true).then(|| NodeReality {
                public_key: text(&tls["reality"]["public_key"]),
                short_id: text(&tls["reality"]["short_id"]),
            }),
        }),
        transport,
        source: None,
        delay: None,
    }
}

impl Location {
    pub fn is_local(&self) -> bool {
        matches!(self, Self::File(_))
    }

    pub fn text(&self) -> String {
        match self {
            Self::File(file) => file.to_string_lossy().into_owned(),
            Self::Url(url) => url.clone(),
        }
    }
}

impl SubscriptionSource {
    pub fn display_name(&self) -> &str {
        if self.name.is_empty() {
            self.file_name.as_deref().unwrap_or("—")
        } else {
            &self.name
        }
    }
}

impl Profile {
    pub fn reorder_node(&mut self, source: Option<Id>, id: Id, target: Id) {
        if let Some(source) = source {
            if let Some(s) = self.subscriptions.iter_mut().find(|s| s.id == source)
                && reorder(&mut s.nodes, id, target, |n| n.id)
            {
                s.custom_order = true;
            }
        } else {
            reorder(&mut self.local_nodes, id, target, |n| n.id);
        }
    }

    pub fn put_node(&mut self, mut node: Node) -> Result<(), String> {
        node.delay = None;
        if node.source.is_some() {
            return self.set_subscription_node_override(node.id, Some(node));
        }
        if let Some(old) = self.local_nodes.iter_mut().find(|n| n.id == node.id) {
            *old = node;
        } else {
            self.local_nodes.push(node);
        }
        Ok(())
    }

    pub fn remove_node(&mut self, id: Id) -> Result<(), String> {
        if self.references_outbound(Outbound::Node(id)) {
            return Err("nodes.referenced".into());
        }
        if let Some(node) = self.local_nodes.iter().position(|n| n.id == id) {
            self.local_nodes.remove(node);
        } else {
            self.set_subscription_node_hidden(id, true)?;
        }
        self.detach_nodes(&HashSet::from([id]));
        Ok(())
    }

    pub fn remove_subscription(&mut self, id: Id) -> Result<(), String> {
        let source = self
            .subscriptions
            .iter()
            .find(|s| s.id == id)
            .ok_or("backend.deleted")?;
        let ids = source.nodes.iter().map(|n| n.id).collect::<HashSet<_>>();
        if ids
            .iter()
            .any(|id| self.references_outbound(Outbound::Node(*id)))
        {
            return Err("subscriptions.referenced".into());
        }
        self.subscriptions.retain(|s| s.id != id);
        for group in &mut self.groups {
            group.sources.retain(|v| *v != id);
        }
        self.detach_nodes(&ids);
        Ok(())
    }

    fn detach_nodes(&mut self, ids: &HashSet<Id>) {
        for group in &mut self.groups {
            group.nodes.retain(|id| !ids.contains(id));
            if matches!(group.selected,Some(GroupMember::Node(id)) if ids.contains(&id)) {
                group.selected = None;
            }
        }
    }

    pub fn remove_rule_set(&mut self, id: Id) -> Result<(), crate::EditError> {
        let index = self
            .rule_sets
            .iter()
            .position(|set| set.id == id)
            .ok_or(crate::EditError::Key("routing.set_deleted"))?;
        let name = &self.rule_sets[index].name;
        if self
            .rules
            .iter()
            .flat_map(|rule| &rule.conditions)
            .any(|condition| condition.kind == "rule_set" && condition.patterns.contains(name))
        {
            return Err(crate::EditError::Key("routing.referenced"));
        }
        self.rule_sets.remove(index);
        Ok(())
    }

    pub fn put_rule_set(&mut self, id: Option<Id>, mut set: RuleSet) -> Result<Id, &'static str> {
        if self
            .rule_sets
            .iter()
            .any(|s| s.name == set.name && Some(s.id) != id)
        {
            return Err("routing.duplicate_name");
        }
        if let Some(id) = id {
            let existing = self
                .rule_sets
                .iter_mut()
                .find(|s| s.id == id)
                .ok_or("routing.set_deleted")?;
            for condition in self
                .rules
                .iter_mut()
                .flat_map(|r| &mut r.conditions)
                .filter(|c| c.kind == "rule_set")
            {
                for item in &mut condition.patterns {
                    if *item == existing.name {
                        *item = set.name.clone();
                    }
                }
            }
            set.id = id;
            *existing = set;
            Ok(id)
        } else {
            let id = self.allocate_id().map_err(|_| "error.save")?;
            set.id = id;
            self.rule_sets.push(set);
            Ok(id)
        }
    }

    pub fn rebase(&mut self, base: &Profile, latest: &Profile) {
        self.next_id = self.next_id.max(latest.next_id);
        self.rule_set_version = latest.rule_set_version;
        for set in &mut self.rule_sets {
            if let Some(current) = latest.rule_sets.iter().find(|s| s.id == set.id)
                && let Some(previous) = base.rule_sets.iter().find(|s| s.id == set.id)
                && set.location == current.location
                && set.headers == current.headers
                && set.updated_at_ms == previous.updated_at_ms
            {
                set.updated_at_ms = current.updated_at_ms;
            }
        }
        self.mode = latest.mode;
        self.global_group = latest.global_group;
        self.settings.tun_enabled = latest.settings.tun_enabled;
        for group in &mut self.groups {
            if let Some(current) = latest.groups.iter().find(|g| g.id == group.id) {
                group.selected = current.selected;
            }
        }
        for current in &latest.subscriptions {
            let Some(previous) = base.subscriptions.iter().find(|s| s.id == current.id) else {
                if !self.subscriptions.iter().any(|s| s.id == current.id) {
                    self.subscriptions.push(current.clone());
                }
                continue;
            };
            let Some(edited) = self.subscriptions.iter_mut().find(|s| s.id == current.id) else {
                continue;
            };
            if current.updated_at_ms == previous.updated_at_ms
                && current.location == previous.location
                && current.headers == previous.headers
            {
                continue;
            }
            let order: std::collections::HashMap<_, _> = edited
                .nodes
                .iter()
                .enumerate()
                .map(|(i, n)| (n.id, (i, n)))
                .collect();
            let mut next = current.clone();
            for node in &mut next.nodes {
                if let Some((_, local)) = order.get(&node.id) {
                    node.hidden = local.hidden;
                    node.edited = local.edited.clone();
                }
            }
            if edited.custom_order {
                next.custom_order = true;
                next.nodes
                    .sort_by_key(|n| order.get(&n.id).map_or(usize::MAX, |(i, _)| *i));
            }
            *edited = next;
        }
    }

    pub fn references_outbound(&self, target: Outbound) -> bool {
        self.fallback == target
            || self
                .rules
                .iter()
                .any(|rule| rule.dns_server.is_none() && rule.target == target)
    }
}

pub fn reorder<T>(
    items: &mut Vec<T>,
    moved: u64,
    destination: u64,
    id: impl Fn(&T) -> u64,
) -> bool {
    if moved == destination {
        return false;
    }
    let Some(from) = items.iter().position(|item| id(item) == moved) else {
        return false;
    };
    let Some(to) = items.iter().position(|item| id(item) == destination) else {
        return false;
    };
    let item = items.remove(from);
    items.insert(to, item);
    true
}
