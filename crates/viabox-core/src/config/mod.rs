mod dns;
mod inbound;
pub mod merge;
mod outbound;
pub use dns::dns_endpoint;
use dns::{dns_config, dns_detour};
pub use inbound::TunSettings;
use outbound::build_outbounds;
pub(crate) use outbound::speed_test_config;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    net::{IpAddr, SocketAddr},
    path::Path,
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::{Host, Url};

use crate::{
    GroupMember, LOCAL_SOURCE_ID, Node, NodeTransport, Outbound, Profile, member_tag, merge_config,
    profile::node_from_outbound,
    routing::{GLOBAL_TAG, route_config},
};

pub(crate) const MIXED_TAG: &str = "viabox-mixed";

pub const DEFAULT_API_PORT: u16 = 9090;

pub(crate) const DEFAULT_DIRECT_DNS: &str = "119.29.29.29";

pub(crate) const DEFAULT_REMOTE_DNS: &str = "https://1.1.1.1/dns-query";

pub const LATENCY_TEST_URLS: &[&str] = &[
    "https://www.google.com/generate_204",
    "https://www.youtube.com/generate_204",
    "https://www.googlevideo.com/generate_204",
    "https://www.gstatic.com/generate_204",
    "https://www.apple.com/library/test/success.html",
    "http://www.msftconnecttest.com/connecttest.txt",
];

pub const DOWNLOAD_TEST_URLS: &[&str] = &[
    "https://cachefly.cachefly.net/50mb.test",
    "https://cachefly.cachefly.net/100mb.test",
    "https://cachefly.cachefly.net/1mb.test",
    "https://cachefly.cachefly.net/10mb.test",
    "https://speed.cloudflare.com/__down?bytes=10000000",
    "https://speed.cloudflare.com/__down?bytes=50000000",
    "https://speed.cloudflare.com/__down?bytes=99999999",
];

pub const DEFAULT_LATENCY_TEST_URL: &str = LATENCY_TEST_URLS[3];

pub const DEFAULT_DOWNLOAD_TEST_URL: &str = DOWNLOAD_TEST_URLS[4];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Trace,
    Debug,
    #[default]
    Info,
    Warn,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum IcmpPolicy {
    #[default]
    Rules,
    Direct,
    Reject,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkSettings {
    pub mixed_port: u16,
    pub allow_lan: bool,
    pub username: String,
    pub password: String,
    pub api_port: u16,
    pub api_secret: Option<String>,
    pub log_level: LogLevel,
    pub udp: bool,
    pub test_url: String,
    pub download_test_url: String,
    pub public_ip_url: String,
    pub tun_enabled: bool,
    pub tun: TunSettings,
    pub dns: DnsSettings,
}

impl Default for NetworkSettings {
    fn default() -> Self {
        Self {
            mixed_port: 7890,
            allow_lan: false,
            username: String::new(),
            password: String::new(),
            api_port: DEFAULT_API_PORT,
            api_secret: None,
            log_level: LogLevel::Info,
            udp: true,
            test_url: DEFAULT_LATENCY_TEST_URL.into(),
            download_test_url: DEFAULT_DOWNLOAD_TEST_URL.into(),
            public_ip_url: crate::PUBLIC_IP_URL.into(),
            tun_enabled: false,
            tun: TunSettings::default(),
            dns: DnsSettings::default(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DnsSettings {
    pub enabled: bool,
    pub servers: Vec<String>,
    pub default_server: Option<String>,
    pub bootstrap_server: Option<String>,
    pub proxy_server: Option<String>,
    pub remote_server: Option<String>,
    pub strategy: String,
    pub cache: bool,
    pub cache_capacity: u32,
    pub reverse_mapping: bool,
    pub hosts: BTreeMap<String, Vec<IpAddr>>,
}

impl Default for DnsSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            servers: vec![DEFAULT_DIRECT_DNS.into(), DEFAULT_REMOTE_DNS.into()],
            default_server: None,
            bootstrap_server: None,
            proxy_server: None,
            remote_server: None,
            strategy: "prefer_ipv4".into(),
            cache: true,
            cache_capacity: 4096,
            reverse_mapping: false,
            hosts: BTreeMap::new(),
        }
    }
}

#[derive(Clone)]
pub struct ConfigPreview {
    pub base: Value,
    pub config: Value,
    pub overrides: Vec<crate::ConfigOverride>,
}

pub(crate) struct MixedEndpoint {
    pub address: SocketAddr,
    pub auth: Option<(String, String)>,
}

impl ConfigPreview {
    pub fn mixed_address(&self) -> Option<SocketAddr> {
        self.mixed_endpoint().map(|endpoint| endpoint.address)
    }

    pub(crate) fn mixed_endpoint(&self) -> Option<MixedEndpoint> {
        let inbound = self.config["inbounds"]
            .as_array()?
            .iter()
            .find(|inbound| inbound["type"] == "mixed" && inbound["tag"] == MIXED_TAG)?;
        let address: IpAddr = inbound["listen"].as_str()?.parse().ok()?;
        let address = match address {
            IpAddr::V4(address) if address.is_unspecified() => "127.0.0.1".parse().ok()?,
            IpAddr::V6(address) if address.is_unspecified() => "::1".parse().ok()?,
            address if address.is_loopback() => address,
            _ => return None,
        };

        let port = inbound["listen_port"].as_u64()?.try_into().ok()?;
        if port == 0 {
            return None;
        }

        let mut auth = None;
        if let Some(users) = inbound["users"].as_array()
            && let Some(user) = users.first()
        {
            auth = Some((
                user["username"].as_str()?.into(),
                user["password"].as_str()?.into(),
            ));
        }
        Some(MixedEndpoint {
            address: SocketAddr::new(address, port),
            auth,
        })
    }

    pub(crate) fn groups(&self) -> HashSet<String> {
        self.config["outbounds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|outbound| matches!(outbound["type"].as_str(), Some("selector" | "urltest")))
            .filter_map(|outbound| outbound["tag"].as_str())
            .filter(|tag| *tag != GLOBAL_TAG)
            .map(str::to_owned)
            .collect()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("custom JSON must be an object")]
    JsonObject,
    #[error("invalid API port")]
    ApiPort,
    #[error("API and proxy ports must differ")]
    PortConflict,
    #[error("invalid mixed inbound port or credentials")]
    Mixed,
    #[error("missing TUN address or MTU")]
    Tun,
    #[error("profile: {0}")]
    Profile(String),
    #[error("test URL: {0}")]
    TestUrl(String),
    #[error("groups: {0}")]
    Groups(String),
    #[error("DNS: {0}")]
    Dns(String),
    #[error("nodes: {0}")]
    Nodes(String),
    #[error("routing: {0}")]
    Routing(String),
}

impl Profile {
    pub fn preview(&self, work_dir: impl AsRef<Path>) -> Result<ConfigPreview, ConfigError> {
        let work_dir = work_dir.as_ref();
        let rule_sets_dir = work_dir.with_file_name("rule-sets");

        self.validate_ids().map_err(ConfigError::Profile)?;
        if !self.extension.is_object() {
            return Err(ConfigError::JsonObject);
        }

        let settings = &self.settings;
        if settings.api_port == 0 {
            return Err(ConfigError::ApiPort);
        }

        if settings.api_port == settings.mixed_port {
            return Err(ConfigError::PortConflict);
        }

        if settings.mixed_port == 0
            || (settings.allow_lan && settings.username.is_empty() != settings.password.is_empty())
        {
            return Err(ConfigError::Mixed);
        }

        if self.groups.iter().any(|group| group.automatic) {
            crate::sources::http_url(&settings.test_url).map_err(ConfigError::TestUrl)?;
        }

        let nodes = self.nodes();
        validate_groups(self, &nodes).map_err(ConfigError::Groups)?;
        let (dns, default_resolver, proxy_resolver) =
            dns_config(self, dns_detour(self, &nodes)).map_err(ConfigError::Dns)?;
        let mut outbounds =
            build_outbounds(self, proxy_resolver.as_deref()).map_err(ConfigError::Nodes)?;

        for group in &self.groups {
            let mut tags: Vec<_> = group.choices(&nodes).into_iter().map(member_tag).collect();
            if tags.is_empty() {
                tags.push("direct".into());
            }

            let mut outbound = json!({
                "type":if group.automatic {"urltest"} else {"selector"},
                "tag":member_tag(GroupMember::Group(group.id)), "outbounds":tags,
            });
            if group.automatic {
                outbound["url"] = json!(settings.test_url);
            } else {
                outbound["default"] = json!(
                    group
                        .current_member(&nodes, &self.groups)
                        .map(member_tag)
                        .unwrap_or_else(|| tags[0].clone())
                );
            }
            outbounds.push(outbound);
        }

        if !self.groups.is_empty() {
            let tags: Vec<_> = self
                .groups
                .iter()
                .map(|group| member_tag(GroupMember::Group(group.id)))
                .collect();
            outbounds.push(json!({"type":"selector","tag":GLOBAL_TAG,"outbounds":tags,
                "default":self.global_group.map(|id| member_tag(GroupMember::Group(id))).unwrap_or_else(|| tags[0].clone())
            }));
        }

        let mut mixed = json!({
            "type":"mixed","tag":MIXED_TAG,"listen_port":settings.mixed_port,
            "listen":if settings.allow_lan {"0.0.0.0"} else {"127.0.0.1"}
        });

        if settings.allow_lan && !settings.username.is_empty() {
            mixed["users"] = json!([{"username":settings.username,"password":settings.password}]);
        }
        let mut inbounds = vec![mixed];
        let mut rules = vec![json!({"action":"sniff"})];

        if settings.dns.enabled {
            rules.push(json!({
                "type": "logical",
                "mode": "or",
                "rules": [{"port": [53]}, {"protocol": ["dns"]}],
                "action": "hijack-dns"
            }));
        }

        if settings.tun_enabled {
            let tun = &settings.tun;
            let addresses = tun.interface_addresses();
            if tun.mtu == 0 || addresses.is_empty() {
                return Err(ConfigError::Tun);
            }

            let mut inbound = json!({
                "type":"tun","tag":"tun","address":addresses,"mtu":tun.mtu,
                "auto_route":tun.auto_route,"strict_route":tun.strict_route,"stack":tun.stack,
            });
            #[cfg(target_os = "linux")]
            {
                inbound["auto_redirect"] = json!(tun.auto_route && tun.auto_redirect);
            }
            if let Some(name) = &tun.name {
                inbound["interface_name"] = json!(name);
            }

            let route_exclude = tun.route_exclude_addresses();
            if !route_exclude.is_empty() {
                inbound["route_exclude_address"] = json!(route_exclude);
            }

            inbounds.push(inbound);

            match tun.icmp {
                IcmpPolicy::Rules => {}
                IcmpPolicy::Direct => rules.push(
                    json!({"inbound":"tun","network":"icmp","action":"route","outbound":"direct"}),
                ),
                IcmpPolicy::Reject => {
                    rules.push(json!({"inbound":"tun","network":"icmp","action":"reject"}))
                }
            }
        }

        if !settings.udp {
            rules.push(json!({"network":"udp","action":"reject"}));
        }
        let mut route = route_config(self, &nodes, work_dir, &rule_sets_dir, rules)
            .map_err(ConfigError::Routing)?;
        route["find_process"] = json!(true);
        route["default_domain_resolver"] = json!(default_resolver);
        if settings.tun_enabled && settings.tun.auto_route {
            route["auto_detect_interface"] = json!(true);
        }
        let base = json!({
            "log":{"level":settings.log_level},
            "inbounds":inbounds,"outbounds":outbounds,"route":route,"dns":dns,
        });

        let (config, overrides) = merge_config(base.clone(), &self.extension);

        if config["route"]["rule_set"]
            .as_array()
            .is_some_and(|sets| sets.iter().any(|set| set["type"] == "remote"))
        {
            return Err(ConfigError::Routing(
                "import remote rule sets through ViaBox".into(),
            ));
        }

        Ok(ConfigPreview {
            base,
            config,
            overrides,
        })
    }
}

fn validate_groups(profile: &Profile, nodes: &[Node]) -> Result<(), String> {
    let sources: HashSet<_> = profile
        .subscriptions
        .iter()
        .map(|source| source.id)
        .collect();
    let all_nodes: HashSet<_> = nodes
        .iter()
        .map(|node| node.id)
        .chain(
            profile
                .subscriptions
                .iter()
                .flat_map(|source| source.nodes.iter().map(|node| node.id)),
        )
        .collect();
    let groups: HashSet<_> = profile.groups.iter().map(|group| group.id).collect();
    let mut names = HashSet::new();

    for group in &profile.groups {
        if group.name.trim().is_empty() || !names.insert(group.name.as_str()) {
            return Err("strategy group names must be non-empty and unique".into());
        }
        if group
            .sources
            .iter()
            .any(|id| *id != LOCAL_SOURCE_ID && !sources.contains(id))
            || group.nodes.iter().any(|id| !all_nodes.contains(id))
            || group.groups.iter().any(|id| !groups.contains(id))
        {
            return Err(format!(
                "strategy group '{}' contains a missing reference",
                group.name
            ));
        }
        if group.reaches(group.id, &profile.groups) {
            return Err(format!(
                "strategy group '{}' participates in a cycle",
                group.name
            ));
        }
    }
    Ok(())
}
