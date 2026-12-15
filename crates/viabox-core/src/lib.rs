mod group;
mod node;
pub use config::merge::{ConfigOverride, merge_config};
pub use group::*;
pub use node::*;
pub use routing::edit::{EditError, Reference, RuleAction, append_rules, cidr, save_rule};
mod config;
mod history;
mod profile;
mod proxy;
mod public_ip;
mod routing;
mod runtime;
mod sources;
mod speed_test;

pub use config::{
    ConfigError, ConfigPreview, DEFAULT_API_PORT, DEFAULT_DOWNLOAD_TEST_URL,
    DEFAULT_LATENCY_TEST_URL, DOWNLOAD_TEST_URLS, DnsSettings, IcmpPolicy, LATENCY_TEST_URLS,
    LogLevel, NetworkSettings, TunSettings, dns_endpoint,
};
pub use history::{ConnectionView, LiveConnection, Traffic};
pub use profile::*;
pub use public_ip::{PUBLIC_IP_URL, PUBLIC_IP_URLS, PublicIp, PublicIpRequest, public_ip_url};
pub use routing::{
    DEFAULT_RULE_SET_INTERVAL_MINUTES, Outbound, OutboundMode, Rule, RuleCondition, RuleMode,
    RuleSet, RuleSetFormat, supports_dns_condition,
};
pub use runtime::*;
pub use sources::{
    DownloadError, DownloadRoute, RefreshReport, RequestHeaders, parse_request_headers,
};
pub use speed_test::{NodeTest, NodeTestResults};
pub use viabox_sing_box as sing_box;
pub use viabox_stats as stats;
pub use viabox_subscription::Error as SubscriptionError;

pub type Id = u64;
pub const LOCAL_SOURCE_ID: Id = 0;

#[cfg(test)]
mod tests {
    use regex::Regex;
    use serde_json::json;

    use super::*;

    #[test]
    fn extension_merges_objects_and_prepends_array_items() {
        let (result, overrides) = merge_config(
            json!({"route":{"rules":[{"domain":"gui.test"}],"final":"direct"},"dns":{"servers":["gui"],"rules":[1]}}),
            &json!({"route":{"rules":[{"domain":"extension.test"}],"final":"proxy"},"dns":{"strategy":"prefer_ipv4","servers":["extension"],"rules":[]}}),
        );

        assert_eq!(
            result,
            json!({
                "route":{"rules":[{"domain":"extension.test"},{"domain":"gui.test"}],"final":"proxy"},
                "dns":{"servers":["extension","gui"],"rules":[1],"strategy":"prefer_ipv4"}
            })
        );
        assert_eq!(overrides.len(), 3);
        assert!(overrides.contains(&ConfigOverride::Prepend("dns.servers".into())));
        assert!(overrides.contains(&ConfigOverride::Value("route.final".into())));
        assert!(overrides.contains(&ConfigOverride::Prepend("route.rules".into())));
    }

    #[test]
    fn extension_merges_matching_tags_in_place_and_prepends_only_new_items() {
        let (config, overrides) = merge_config(
            json!({
                "outbounds": [
                    {"tag":"direct","type":"direct"},
                    {"tag":"proxy","tls":{"enabled":true,"alpn":["h2"]}}
                ],
                "dns":{"servers":[{"tag":"proxy","server":"192.0.2.1"}]}
            }),
            &json!({
                "outbounds": [
                    {"tag":"extra"},
                    {"tag":"proxy","tls":{"alpn":["h3"],"server_name":"example.test"}},
                    {"type":"direct"},
                    {"tag":"proxy","tls":{"enabled":false}}
                ],
                "dns":{"servers":[{"tag":"proxy","server_port":53}]}
            }),
        );

        assert_eq!(
            config["outbounds"],
            json!([
                {"tag":"extra"},
                {"type":"direct"},
                {"tag":"direct","type":"direct"},
                {"tag":"proxy","tls":{"enabled":false,"alpn":["h3","h2"],"server_name":"example.test"}}
            ])
        );
        assert_eq!(
            config["dns"]["servers"],
            json!([
                {"tag":"proxy","server":"192.0.2.1","server_port":53}
            ])
        );
        assert_eq!(
            overrides,
            [
                ConfigOverride::Prepend("outbounds[tag=proxy].tls.alpn".into()),
                ConfigOverride::Value("outbounds[tag=proxy].tls.enabled".into()),
                ConfigOverride::Prepend("outbounds".into()),
            ]
        );
    }

    #[test]
    fn empty_and_non_string_tags_do_not_identify_array_entries() {
        let items = json!([{"tag":""},{"tag":" "},{"tag":1},{"tag":null},{}]);
        let (config, overrides) = merge_config(json!({"items":items}), &json!({"items":items}));
        assert_eq!(config["items"].as_array().unwrap().len(), 10);
        assert_eq!(overrides, [ConfigOverride::Prepend("items".into())]);
    }

    #[test]
    fn group_references_multiple_sources_and_selects_lowest_latency() {
        let node = |id, name: &str, source, delay| Node {
            flow: String::new(),
            tls: None,
            transport: None,
            id,
            name: name.into(),
            protocol: "Trojan".into(),
            server: "example.test".into(),
            port: 443,
            credential: "demo-password".into(),
            cipher: String::new(),
            source: Some(source),
            delay: Some(delay),
        };
        let nodes = [
            node(1, "HK 01", 10, 55),
            node(2, "香港 02", 20, 30),
            node(3, "US", 20, 10),
        ];
        let group = Group {
            icon: GroupIcon::default(),
            id: 1,
            name: "香港自动".into(),
            automatic: true,
            all_sources: false,
            sources: vec![10, 20],
            nodes: vec![1],
            groups: Vec::new(),
            name_pattern: Some(Regex::new(r"(?i)\bHK\b|香港").unwrap()),
            exclude_pattern: None,
            selected: None,
        };

        assert_eq!(group.members(&nodes).len(), 2);
        assert_eq!(group.current(&nodes, &[]).map(|node| node.id), Some(2));
    }
}
