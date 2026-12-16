use std::{env, fs, io, path::PathBuf, time::Duration};

use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{sleep, timeout},
};
use viabox_core::{
    Core, CoreError, CoreOptions, DownloadRoute, EnginePermissions, Group, GroupIcon, GroupMember,
    Location, NodeTest, Outbound, OutboundMode, Profile, RuleSet, SubscriptionSource, TunSettings,
    member_tag,
    sing_box::{ApiClient, ApiCode},
    stats::{Dimension, Query},
};

fn source(id: u64, path: PathBuf) -> SubscriptionSource {
    SubscriptionSource {
        id,
        name: format!("Source {id}"),
        location: Location::File(path),
        update_interval_minutes: 60,
        download_route: DownloadRoute::Direct,
        headers: Default::default(),
        updated_at_ms: None,
        usage: None,
        file_name: None,
        custom_order: false,
        nodes: Vec::new(),
    }
}

fn group(id: u64) -> Group {
    Group {
        id,
        name: format!("Group {id}"),
        icon: GroupIcon::default(),
        automatic: false,
        all_sources: true,
        sources: Vec::new(),
        nodes: Vec::new(),
        groups: Vec::new(),
        name_pattern: None,
        exclude_pattern: None,
        selected: None,
    }
}

#[test]
fn api_port_is_persisted_and_distinct_from_the_proxy_port() {
    let root = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: root.path().into(),
        sing_box: "sing-box".into(),
    };
    let mut core = Core::open(options.clone()).unwrap();
    let mut profile = core.profile().clone();
    assert_eq!(profile.settings.api_port, 9090);
    for invalid in [0, profile.settings.mixed_port] {
        profile.settings.api_port = invalid;
        assert!(core.save_profile(profile.clone()).is_err());
    }

    profile.settings.api_port = 12345;
    core.save_profile(profile).unwrap();
    assert!(core.has_pending_changes());
    drop(core);
    let reopened = Core::open(options.clone()).unwrap();
    assert_eq!(reopened.profile().settings.api_port, 12345);
}

#[test]
fn tun_stack_defaults_to_gvisor_and_respects_saved_choices() {
    assert_eq!(TunSettings::default().stack, "gvisor");
    let missing: TunSettings = serde_json::from_value(json!({})).unwrap();
    assert_eq!(missing.stack, "gvisor");

    for stack in ["system", "mixed", "gvisor"] {
        let tun: TunSettings = serde_json::from_value(json!({"stack": stack})).unwrap();
        assert_eq!(tun.stack, stack);
    }
}

#[test]
fn validates_group_cycles_and_preserves_json_overrides() {
    let mut profile = Profile::default();
    let mut first = group(1);
    first.groups.push(2);
    let mut second = group(2);
    second.groups.push(1);
    profile.groups = vec![first, second];
    assert!(
        profile
            .preview(".")
            .err()
            .unwrap()
            .to_string()
            .contains("cycle")
    );

    profile.groups.clear();
    profile.extension = json!({"log":{"level":"warn"},"route":{"final":"direct"}});
    let preview = profile.preview(".").unwrap();
    assert_eq!(preview.config["log"]["level"], "warn");
    assert_eq!(
        preview.overrides,
        [viabox_core::ConfigOverride::Value("log.level".into())]
    );
}

#[test]
fn tun_extension_follows_the_switch_and_preserves_generated_fields() {
    let mut profile = Profile::default();
    profile.extension = json!({"inbounds":[
        {"type":"tun","tag":"tun","mtu":1400,"exclude_interface":["eth0"],"address":[]},
        {"type":"socks","tag":"extra","listen_port":1080}
    ]});
    profile.settings.tun_enabled = true;
    let preview = profile.preview(".").unwrap();
    let inbounds = preview.config["inbounds"].as_array().unwrap();
    assert_eq!(inbounds.len(), 3);
    assert_eq!(inbounds[0]["tag"], "extra");
    assert_eq!(inbounds[1], preview.base["inbounds"][0]);
    let mut expected = preview.base["inbounds"][1].clone();
    expected["mtu"] = json!(1400);
    expected["exclude_interface"] = json!(["eth0"]);
    assert_eq!(inbounds[2], expected);
    assert_eq!(
        preview.overrides,
        [
            viabox_core::ConfigOverride::Value("inbounds[tag=tun].mtu".into()),
            viabox_core::ConfigOverride::Prepend("inbounds".into()),
        ]
    );

    profile.settings.tun_enabled = false;
    let disabled = profile.preview(".").unwrap();
    assert_eq!(
        disabled.config["inbounds"],
        json!([inbounds[0], inbounds[1]])
    );

    profile.settings.tun_enabled = true;
    assert_eq!(profile.preview(".").unwrap().config, preview.config);
}

#[cfg(target_os = "linux")]
#[test]
fn tun_auto_redirect_defaults_on_and_requires_auto_route() {
    let mut profile = Profile::default();
    profile.settings.tun_enabled = true;
    profile.settings.tun = serde_json::from_value(json!({"auto_route":true})).unwrap();
    let redirect =
        |p: &Profile| p.preview(".").unwrap().config["inbounds"][1]["auto_redirect"].clone();
    assert_eq!(redirect(&profile), true);
    profile.settings.tun.auto_route = false;
    assert_eq!(redirect(&profile), false);
    profile.settings.tun.auto_route = true;
    assert_eq!(redirect(&profile), true);
    profile.extension = json!({"inbounds":[{"tag":"tun","auto_route":false}]});
    assert_eq!(redirect(&profile), false);
    profile.extension = json!({"inbounds":[{"tag":"tun","auto_redirect":false}]});
    assert_eq!(redirect(&profile), false);
    profile.extension = json!({});
    profile.settings.tun.auto_redirect = false;
    let saved = serde_json::to_value(&profile.settings.tun).unwrap();
    profile.settings.tun = serde_json::from_value(saved).unwrap();
    assert_eq!(redirect(&profile), false);
}

#[cfg(not(target_os = "linux"))]
#[test]
fn tun_does_not_generate_auto_redirect_outside_linux() {
    let mut profile = Profile::default();
    profile.settings.tun_enabled = true;
    let config = profile.preview(".").unwrap().config;
    assert!(config["inbounds"][1].get("auto_redirect").is_none());
}

#[test]
fn tun_ipv6_preserves_custom_addresses_and_respects_the_switch() {
    let mut profile = Profile::default();
    profile.settings.tun_enabled = true;
    profile.settings.tun = serde_json::from_value(json!({
        "addresses":["172.19.0.1/30","fd00::1/126"],
        "route_exclude":["192.168.0.0/16","fc00::/7"]
    }))
    .unwrap();

    let config = profile.preview(".").unwrap().config;
    assert_eq!(
        config["inbounds"][1]["address"],
        json!(["172.19.0.1/30", "fd00::1/126"])
    );
    assert_eq!(
        config["inbounds"][1]["route_exclude_address"],
        json!(["192.168.0.0/16", "fc00::/7"])
    );

    profile.settings.tun.enable_ipv6 = Some(false);
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["inbounds"][1]["address"], json!(["172.19.0.1/30"]));
    assert_eq!(
        config["inbounds"][1]["route_exclude_address"],
        json!(["192.168.0.0/16"])
    );

    let tun = &mut profile.settings.tun;
    tun.addresses.retain(|address| !address.contains(':'));
    tun.enable_ipv6 = Some(true);
    let config = profile.preview(".").unwrap().config;
    assert_eq!(
        config["inbounds"][1]["address"],
        json!(["172.19.0.1/30", "fdfe:dcba:9876::1/126"])
    );
}

fn presets() -> Profile {
    Profile::with_defaults(&preset_names()).unwrap()
}

fn preset_names() -> viabox_core::BuiltinNames {
    viabox_core::BuiltinNames {
        hong_kong: "香港",
        taiwan: "台湾",
        singapore: "新加坡",
        japan: "日本",
        us: "美国",
        korea: "韩国",
        global: "全球手动",
        reject_quic: "拒绝 UDP 443",
        public_ip: "公网 IP 查询走代理",
        google: "Google 走代理",
        private_ip: "局域网 IP 直连",
        private_domain: "局域网域名直连",
        dns_ip: "国内公共 DNS 地址直连",
        dns_domain: "国内公共 DNS 域名直连",
        cn_ip: "中国大陆 IP 直连",
        cn_domain: "中国大陆域名直连",
        google_dns: "Google 域名使用远程 DNS",
        cn_dns: "中国大陆域名使用直连 DNS",
    }
}

#[test]
fn tun_dns_uses_the_configured_direct_and_remote_resolvers() {
    let mut profile = presets();
    profile.settings.dns.servers.swap(0, 1);
    profile.settings.dns.default_server = Some("119.29.29.29".into());
    profile.settings.tun_enabled = true;
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["route"]["auto_detect_interface"], true);
    assert_eq!(config["dns"]["final"], "dns-2");
    assert_eq!(config["route"]["default_domain_resolver"], "dns-2");
    assert_eq!(
        config["dns"]["rules"][0],
        json!({"rule_set":["geosite-google"],"action":"route","server":"dns-1"})
    );
    assert_eq!(
        config["dns"]["rules"][1],
        json!({"rule_set":["geosite-cn"],"action":"route","server":"dns-2"})
    );
    assert!(config["dns"]["servers"][0].get("detour").is_none());

    profile.settings.dns.default_server = Some(profile.settings.dns.servers[0].clone());
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["dns"]["final"], "dns-1");
    assert_eq!(config["route"]["default_domain_resolver"], "dns-1");
}

#[test]
fn dns_interception_applies_to_all_inbounds_before_udp_rejection() {
    for tun_enabled in [false, true] {
        let mut profile = Profile::default();
        profile.settings.tun_enabled = tun_enabled;
        profile.settings.udp = false;
        profile.settings.dns.enabled = true;

        let config = profile.preview(".").unwrap().config;
        let rules = config["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0], json!({"action":"sniff"}));
        assert_eq!(
            rules[1],
            json!({
                "type": "logical",
                "mode": "or",
                "rules": [{"port": [53]}, {"protocol": ["dns"]}],
                "action": "hijack-dns"
            })
        );
        assert_eq!(rules[2], json!({"network":"udp","action":"reject"}));

        profile.settings.dns.enabled = false;
        let config = profile.preview(".").unwrap().config;
        let rules = config["route"]["rules"].as_array().unwrap();
        assert_eq!(rules[0], json!({"action":"sniff"}));
        assert!(rules.iter().all(|rule| rule["action"] != "hijack-dns"));
    }
}

#[test]
fn dns_fallback_follows_the_remote_server_without_changing_direct_dialing() {
    let mut profile = presets();
    let id = profile.allocate_id().unwrap();
    profile.local_nodes.push(viabox_core::Node {
        id,
        name: "test".into(),
        protocol: "SOCKS".into(),
        server: "proxy.example".into(),
        port: 1080,
        credential: String::new(),
        cipher: String::new(),
        flow: String::new(),
        tls: None,
        transport: None,
        source: None,
        delay: None,
    });
    profile.fallback = Outbound::Node(id);
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["dns"]["final"], "dns-2");
    assert_eq!(config["dns"]["servers"][1]["server"], "1.1.1.1");
    assert_eq!(config["dns"]["servers"][1]["detour"], format!("node-{id}"));
    assert_eq!(config["route"]["default_domain_resolver"], "dns-1");
    assert_eq!(
        config["dns"]["rules"][0],
        json!({"clash_mode":"Direct","action":"route","server":"dns-1"})
    );
    assert_eq!(
        config["dns"]["rules"][2],
        json!({"rule_set":["geosite-cn"],"action":"route","server":"dns-1"})
    );

    profile.settings.dns.default_server = Some("119.29.29.29".into());
    profile.settings.dns.servers.swap(0, 1);
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["dns"]["final"], "dns-1");
    assert_eq!(config["dns"]["servers"][0]["server"], "1.1.1.1");
    assert_eq!(config["route"]["default_domain_resolver"], "dns-2");
    assert_eq!(config["dns"]["rules"][2]["server"], "dns-2");

    profile.settings.dns.default_server = None;
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["route"]["default_domain_resolver"], "dns-1");
    assert!(config["dns"]["servers"][0].get("detour").is_none());
    assert_eq!(config["dns"]["final"], "viabox-remote-dns");
    assert_eq!(config["dns"]["rules"][1]["server"], "viabox-remote-dns");
    assert_eq!(config["dns"]["servers"][2]["tag"], "viabox-remote-dns");
    assert_eq!(config["dns"]["servers"][2]["detour"], format!("node-{id}"));

    profile.settings.dns.remote_server = None;
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["dns"]["final"], "dns-1");
    assert_eq!(config["dns"]["servers"].as_array().unwrap().len(), 2);
}

#[test]
fn empty_or_disabled_dns_uses_the_local_resolver() {
    let mut profile = Profile::default();
    profile.settings.dns.servers.clear();
    let config = profile.preview(".").unwrap().config;
    assert_eq!(
        config["dns"]["servers"],
        json!([{"type":"local","tag":"dns-local"}])
    );
    assert_eq!(config["dns"]["final"], "dns-local");
    assert_eq!(config["route"]["default_domain_resolver"], "dns-local");

    let mut profile = presets();
    profile.settings.dns.enabled = false;
    let config = profile.preview(".").unwrap().config;
    assert_eq!(config["dns"]["final"], "dns-local");
    assert_eq!(config["dns"]["rules"], json!([]));
}

#[test]
fn dns_rule_uses_the_selected_server_without_becoming_a_route_rule() {
    let mut profile = presets();
    profile.settings.dns.servers.push("223.5.5.5".into());
    let id = profile.allocate_id().unwrap();
    profile.rules.push(viabox_core::Rule {
        id,
        name: "国内域名解析".into(),
        mode: viabox_core::RuleMode::Any,
        conditions: vec![
            viabox_core::RuleCondition {
                kind: "rule_set".into(),
                patterns: vec!["geosite-cn".into()],
            },
            viabox_core::RuleCondition {
                kind: "domain_suffix".into(),
                patterns: vec!["example.test".into()],
            },
        ],
        target: Outbound::Direct,
        dns_server: Some("223.5.5.5".into()),
        enabled: true,
    });
    profile.extension =
        json!({"dns":{"rules":[{"domain":"extension.test","action":"route","server":"dns-1"}]}});
    let preview = profile.preview(".").unwrap();
    assert_eq!(
        preview.config["dns"]["rules"][0]["domain"],
        "extension.test"
    );
    assert_eq!(
        preview.config["dns"]["rules"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .clone(),
        json!({
            "type":"logical", "mode":"or", "action":"route", "server":"dns-3",
            "rules":[{"rule_set":["geosite-cn"]}, {"domain_suffix":["example.test"]}]
        })
    );
    assert_eq!(
        preview.config["route"]["rules"].as_array().unwrap().len(),
        13
    );
    profile.settings.dns.servers.pop();
    assert!(profile.preview(".").is_err());
}

#[test]
fn missing_rules_stay_local_and_are_due_before_engine_start() {
    let root = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: root.path().join("data"),
        sing_box: root.path().join("sing-box"),
    };
    let core = Core::open_with_defaults(options.clone(), &preset_names()).unwrap();

    assert!(core.engine_info().is_none());
    assert!(core.has_missing_rule_sets());
    assert_eq!(core.due_rule_sets(0).len(), 4);

    let preview = core.preview(core.profile()).unwrap();
    let folder = fs::canonicalize(options.data_dir.join("rule-sets")).unwrap();

    for set in preview.config["route"]["rule_set"].as_array().unwrap() {
        assert_eq!(set["type"], "local");
        assert!(set.get("url").is_none());
        assert!(set.get("update_interval").is_none());
        let file = format!("{}.srs", set["tag"].as_str().unwrap());
        assert_eq!(
            PathBuf::from(set["path"].as_str().unwrap()),
            folder.join(file)
        );
    }

    let mut custom = core.profile().clone();
    custom.extension =
        json!({"route":{"rule_set":[{"type":"remote","url":"https://example.invalid/a.srs"}]}});
    assert!(core.preview(&custom).is_err());
}

#[test]
fn legacy_imports_move_to_user_storage_and_keep_existing_files() {
    let root = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: root.path().join("data"),
        sing_box: root.path().join("sing-box"),
    };
    let bundle = root.path().join("rule-sets");
    let managed = options.data_dir.join("rule-sets");
    fs::create_dir_all(&managed).unwrap();
    fs::create_dir(&bundle).unwrap();

    let mut profile = Profile::default();

    for (id, name) in [(1, "imported"), (2, "edited")] {
        let path = bundle.join(format!("{name}.json"));
        fs::write(&path, "original").unwrap();
        profile.rule_sets.push(RuleSet {
            id,
            name: name.into(),
            location: Location::File(path),
            update_interval_minutes: 0,
            updated_at_ms: None,
            format: None,
            headers: Default::default(),
        });
    }

    fs::write(managed.join("edited.json"), "user changes").unwrap();
    let profile_path = options.data_dir.join("profile.json");
    fs::write(&profile_path, serde_json::to_vec(&profile).unwrap()).unwrap();

    let core = Core::open(options).unwrap();
    let persisted: Profile = serde_json::from_slice(&fs::read(profile_path).unwrap()).unwrap();
    assert_eq!(
        persisted.rule_sets[0].location,
        core.profile().rule_sets[0].location
    );

    for set in &persisted.rule_sets {
        let file = fs::canonicalize(managed.join(format!("{}.json", set.name))).unwrap();
        assert_eq!(set.location, Location::File(file));
    }

    assert_eq!(
        fs::read_to_string(managed.join("imported.json")).unwrap(),
        "original"
    );
    assert_eq!(
        fs::read_to_string(managed.join("edited.json")).unwrap(),
        "user changes"
    );
}

#[test]
fn reinstall_preserves_removed_and_edited_presets_even_with_files_present() {
    let root = tempfile::tempdir().unwrap();
    let directory = root.path().join("rule-sets");
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("geosite-private.srs"), b"SRS\x01fixture").unwrap();
    let options = CoreOptions {
        data_dir: root.path().join("data"),
        sing_box: root.path().join("sing-box"),
    };
    fs::create_dir(&options.data_dir).unwrap();
    let path = options.data_dir.join("profile.json");
    fs::write(&path, br#"{"rule_set_version":0}"#).unwrap();
    let mut core = Core::open(options.clone()).unwrap();
    let saved: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["rule_set_version"], 1);
    let mut profile = core.profile().clone();
    let removed = profile
        .rule_sets
        .iter()
        .find(|s| s.name == "geosite-private")
        .unwrap();
    assert!(removed.updated_at_ms.is_some());
    profile.remove_rule_set(removed.id).unwrap();
    profile.rule_sets[0].location = Location::Url("https://example.test/custom.srs".into());
    core.save_profile(profile.clone()).unwrap();
    drop(core);

    let reopened = Core::open(options).unwrap();
    assert_eq!(reopened.profile().rule_sets.len(), profile.rule_sets.len());
    assert_eq!(
        reopened.profile().rule_sets[0].location,
        profile.rule_sets[0].location
    );
    assert!(
        !reopened
            .profile()
            .rule_sets
            .iter()
            .any(|s| s.name == "geosite-private")
    );
}

#[test]
fn desktop_presets_are_added_once_and_match_nodes_from_every_source() {
    let mut profile = presets();
    assert_eq!(profile.groups.len(), 7);
    let global = &profile.groups[0];
    assert_eq!(global.name, "全球手动");
    assert!(!global.automatic);
    assert_eq!(
        global.groups,
        profile.groups[1..]
            .iter()
            .map(|group| group.id)
            .collect::<Vec<_>>()
    );
    assert_eq!(profile.fallback, Outbound::Group(global.id));
    assert_eq!(profile.global_group, Some(global.id));
    assert_eq!(
        profile
            .rule_sets
            .iter()
            .map(|set| set.name.as_str())
            .collect::<Vec<_>>(),
        [
            "geoip-cn",
            "geosite-cn",
            "geosite-google",
            "geosite-private"
        ]
    );
    for (group, label) in profile.groups[1..].iter().zip([
        "HK 01",
        "台北 01",
        "Singapore 01",
        "东京 01",
        "US 01",
        "🇰🇷 01",
    ]) {
        assert!(group.all_sources);
        assert!(!group.automatic);
        assert!(group.name_pattern.as_ref().unwrap().is_match(label));
    }
    let root = tempfile::tempdir().unwrap();
    let bundled = root.path().join("rule-sets");
    fs::create_dir(&bundled).unwrap();
    for set in &profile.rule_sets {
        fs::write(
            bundled.join(format!("{}.srs", set.name)),
            format!("SRS\x01{}", set.name),
        )
        .unwrap();
    }
    let options = CoreOptions {
        data_dir: root.path().join("data"),
        sing_box: root.path().join("sing-box"),
    };

    let core = Core::open_with_defaults(options.clone(), &preset_names()).unwrap();
    let initial = core.preview(core.profile()).unwrap();
    assert!(!core.has_missing_rule_sets());
    assert_eq!(
        initial.config["dns"]["servers"].as_array().unwrap().len(),
        2
    );
    assert_eq!(initial.config["dns"]["final"], "dns-1");
    assert_eq!(
        initial.config["dns"]["rules"][0]["rule_set"],
        json!(["geosite-google"])
    );
    assert_eq!(
        initial.config["dns"]["rules"][1]["rule_set"],
        json!(["geosite-cn"])
    );
    let sets = initial.config["route"]["rule_set"].as_array().unwrap();
    assert_eq!(sets.len(), 4);
    for set in sets {
        assert_eq!(set["type"], "local");
        assert_eq!(set["format"], "binary");
        assert!(set.get("url").is_none());
        let contents = fs::read(set["path"].as_str().unwrap()).unwrap();
        assert_eq!(
            contents,
            format!("SRS\x01{}", set["tag"].as_str().unwrap()).as_bytes()
        );
    }
    let updated_path = sets[0]["path"].as_str().unwrap();
    let managed = fs::canonicalize(options.data_dir.join("rule-sets")).unwrap();
    assert_eq!(PathBuf::from(updated_path), managed.join("geoip-cn.srs"));
    assert!(!options.data_dir.join("engine/rule-sets").exists());
    let updated_contents = fs::read(sets[1]["path"].as_str().unwrap()).unwrap();
    fs::write(updated_path, &updated_contents).unwrap();
    drop(core);
    let reopened_core = Core::open_with_defaults(options, &preset_names()).unwrap();
    assert_ne!(
        fs::read(bundled.join("geoip-cn.srs")).unwrap(),
        updated_contents
    );
    assert_eq!(fs::read(updated_path).unwrap(), updated_contents);
    drop(reopened_core);
    let routing = initial.config["route"]["rules"].as_array().unwrap();
    assert_eq!(routing.len(), 13);
    assert_eq!(
        routing[4],
        json!({
            "action":"reject", "type":"logical", "mode":"and",
            "rules":[{"network":["udp"]}, {"port":[443]}]
        })
    );
    assert_eq!(
        routing[5]["domain"],
        json!([
            "api.ip.sb",
            "api-ipv4.ip.sb",
            "api-ipv6.ip.sb",
            "api.ipapi.is",
            "api.internetdata.io",
            "api.ip2location.io"
        ])
    );
    assert_eq!(
        routing[5]["outbound"],
        member_tag(GroupMember::Group(global.id))
    );
    assert_eq!(routing[7]["ip_is_private"], true);
    assert_eq!(routing[8]["rule_set"], json!(["geosite-private"]));
    assert_eq!(routing[11]["rule_set"], json!(["geoip-cn"]));
    assert_eq!(routing[12]["rule_set"], json!(["geosite-cn"]));
    assert_eq!(
        initial.config["route"]["final"],
        member_tag(GroupMember::Group(global.id))
    );
    assert_eq!(profile.rule_sets[0].update_interval_minutes, 1440);
    profile.rules.retain(|rule| rule.name != "局域网域名直连");
    profile.rule_sets.pop();
    let reopened: Profile =
        serde_json::from_value(serde_json::to_value(&profile).unwrap()).unwrap();
    assert_eq!(reopened.rule_sets.len(), 3);
    assert_eq!(reopened.rules.len(), 10);
    assert!(reopened.preview(".").is_ok());
}

#[tokio::test]
async fn subscription_save_uses_response_metadata_and_keeps_the_previous_entry_on_failure() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let root = tempfile::tempdir().unwrap();
    let mut core = Core::open(CoreOptions {
        data_dir: root.path().join("data"),
        sing_box: root.path().join("unused-sing-box"),
    })
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!(
        "http://{}/api/download?token=anything",
        listener.local_addr().unwrap()
    );
    let server = tokio::spawn(async move {
        for (disposition, body) in [
            ("", "trojan://test@one.example#One\n"),
            (
                "Content-Disposition: attachment; filename=nodes.yaml\r\n",
                "trojan://changed@two.example#One\n",
            ),
            ("", "invalid subscription"),
        ] {
            let (stream, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut saw_header = false;
            loop {
                let mut line = String::new();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                saw_header |= line.trim().eq_ignore_ascii_case("x-test: enabled");
            }
            assert!(saw_header);
            let response = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\n{disposition}Content-Length: {}\r\n\r\n{body}",
                body.len()
            );
            stream
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    });
    let make_source = || {
        let mut source = source(0, PathBuf::new());
        source.name.clear();
        source.location = Location::Url(url.clone());
        source.headers = viabox_core::parse_request_headers("X-Test: enabled").unwrap();
        source
    };
    let (id, _) = core.save_subscription(None, make_source()).await.unwrap();
    let saved = &core.profile().subscriptions[0];
    assert_eq!(saved.file_name, None);
    assert_eq!(saved.location.default_name().as_deref(), Some("127.0.0.1"));
    let first_node = saved.nodes[0].id;

    core.save_subscription(Some(id), make_source())
        .await
        .unwrap();
    assert_eq!(
        core.profile().subscriptions[0].file_name.as_deref(),
        Some("nodes.yaml")
    );
    assert_eq!(core.profile().nodes()[0].server, "two.example");
    let mut failed = make_source();
    failed.name = "unsaved change".into();
    assert!(core.save_subscription(Some(id), failed).await.is_err());
    assert!(core.profile().subscriptions[0].name.is_empty());
    assert_eq!(core.profile().subscriptions[0].nodes[0].id, first_node);
    server.await.unwrap();
}

#[tokio::test]
#[ignore = "requires VIABOX_TEST_SING_BOX"]
async fn owned_sing_box_uses_native_api_and_records_loopback_traffic() {
    let root = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: root.path().join("viabox"),
        sing_box: PathBuf::from(env::var_os("VIABOX_TEST_SING_BOX").unwrap()),
    };
    let fixture = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let fixture_address = fixture.local_addr().unwrap();
    let fixture_task = tokio::spawn(async move {
        while let Ok((stream, _)) = fixture.accept().await {
            tokio::spawn(serve_proxy_fixture(stream));
        }
    });
    let first_file = root.path().join("first.txt");
    let second_file = root.path().join("second.yaml");
    fs::write(&first_file, format!("http://{fixture_address}#First\n")).unwrap();
    fs::write(
        &second_file,
        format!(
            "proxies:\n  - {{type: http, name: Second, server: 127.0.0.1, port: {}}}\n",
            fixture_address.port(),
        ),
    )
    .unwrap();
    let mut core = Core::open(options.clone()).unwrap();
    let directory = fs::canonicalize(options.data_dir.join("rule-sets")).unwrap();
    let mut profile = core.profile().clone();
    let mixed_port = free_port().await;
    profile.settings.mixed_port = mixed_port;
    profile.settings.api_port = free_port().await;
    profile.settings.dns.enabled = false;

    let rule_set = root.path().join("fixture.json");
    fs::write(
        &rule_set,
        json!({"version":3,"rules":[{"domain":"example.test"}]}).to_string(),
    )
    .unwrap();
    let mut fresh_profile = presets();
    for set in &mut fresh_profile.rule_sets {
        set.location = Location::File(rule_set.clone());
    }
    fresh_profile.settings.mixed_port = mixed_port;
    fresh_profile.settings.api_port = profile.settings.api_port;
    core.save_profile(fresh_profile).unwrap();
    core.start(EnginePermissions::default()).await.unwrap();
    core.stop().await.unwrap();

    profile.subscriptions.push(source(1, first_file));
    profile.subscriptions.push(source(2, second_file));
    profile.groups.push(group(3));
    profile.fallback = Outbound::Group(3);
    profile.rule_sets.push(RuleSet {
        id: 4,
        name: "fixture".into(),
        location: Location::File(rule_set),
        update_interval_minutes: 0,
        updated_at_ms: None,
        format: None,
        headers: Default::default(),
    });
    core.save_profile(profile).unwrap();
    core.refresh_rule_set(4).await.unwrap();
    let mut blocked = core.profile().clone();
    let block_id = blocked.allocate_id().unwrap();
    blocked.rules.push(viabox_core::Rule {
        id: block_id,
        name: "block fixture".into(),
        mode: viabox_core::RuleMode::All,
        conditions: vec![viabox_core::RuleCondition {
            kind: "port".into(),
            patterns: vec![fixture_address.port().to_string()],
        }],
        target: Outbound::Block,
        dns_server: None,
        enabled: true,
    });
    core.save_profile(blocked).unwrap();
    core.start(EnginePermissions::default()).await.unwrap();
    let mut remote = core.profile().clone();
    remote.rules.retain(|rule| rule.id != block_id);
    let remote_rule_set = remote.allocate_id().unwrap();
    remote.rule_sets.push(RuleSet {
        id: remote_rule_set,
        name: "remote-fixture".into(),
        location: Location::Url(format!("http://{fixture_address}/rules.json")),
        update_interval_minutes: 0,
        updated_at_ms: None,
        format: None,
        headers: Default::default(),
    });
    core.save_profile(remote).unwrap();

    // Even an engine that blocks the fixture port must not control rule downloads.
    let revision = core.refresh_rule_set(remote_rule_set).await.unwrap();
    assert_eq!(revision.path, directory.join("remote-fixture.json"));
    assert!(revision.path.is_file());

    core.stop().await.unwrap();
    fs::remove_file(&revision.path).unwrap();
    assert!(core.has_missing_rule_sets());

    core.refresh_rule_set(remote_rule_set).await.unwrap();
    assert!(!core.has_missing_rule_sets());
    assert!(revision.path.is_file());

    core.refresh_subscription(1, None).await.unwrap();
    core.refresh_subscription(2, None).await.unwrap();
    let mut tun_check = core.profile().clone();
    tun_check.settings.tun_enabled = true;
    tun_check.settings.dns.enabled = true;
    tun_check.settings.dns.remote_server = Some("https://1.1.1.1/dns-query".into());
    tun_check
        .settings
        .dns
        .hosts
        .insert("example.test".into(), vec!["127.0.0.1".parse().unwrap()]);
    let checked = core.check(&tun_check).await.unwrap();
    assert_eq!(checked.config["route"]["default_domain_resolver"], "dns-1");
    assert_eq!(checked.config["dns"]["servers"][1]["detour"], "group-3");
    assert_eq!(
        checked.config["dns"]["rules"][1],
        json!({"clash_mode":"Direct","action":"route","server":"dns-1"})
    );

    let member = GroupMember::Node(core.profile().nodes()[1].id);
    let member_tag = member_tag(member);
    core.start(EnginePermissions::default()).await.unwrap();
    let info = core.engine_info().unwrap();
    assert!(info.api_address.ip().is_loopback());
    assert_eq!(info.api_address.port(), core.profile().settings.api_port);
    assert!(!core.has_pending_changes());
    assert!(info.version.starts_with("1.14."));
    let untrusted = ApiClient::new(info.api_address, "wrong-secret").unwrap();
    assert_eq!(
        untrusted.version().await.unwrap_err().code(),
        ApiCode::Unauthenticated
    );

    let api = core.api().unwrap();
    let mut status = api.status(Duration::from_millis(250)).await.unwrap();
    assert!(status.message().await.unwrap().unwrap().traffic_available);
    let mut outbounds = api.outbounds().await.unwrap();
    assert!(
        outbounds
            .message()
            .await
            .unwrap()
            .unwrap()
            .outbounds
            .iter()
            .any(|node| node.tag == member_tag)
    );
    core.select_group_member(3, member).await.unwrap();
    let groups = api
        .groups()
        .await
        .unwrap()
        .message()
        .await
        .unwrap()
        .unwrap();
    let group = groups
        .group
        .iter()
        .find(|group| group.tag == "group-3")
        .unwrap();
    assert_eq!(group.selected, member_tag);
    assert_eq!(group.items.len(), 2);
    core.set_global_group(3).await.unwrap();
    assert_eq!(api.mode().await.unwrap().current_mode, "Global");
    core.set_mode(OutboundMode::Rule).await.unwrap();
    assert!(!core.has_pending_changes());

    let mut saved = core.profile().clone();
    saved.subscriptions[0].updated_at_ms = Some(42);
    core.save_profile(saved.clone()).unwrap();
    assert!(!core.has_pending_changes());
    let mut invalid = saved.clone();
    invalid.settings.api_secret = Some("invalid secret".into());
    core.save_profile(invalid).unwrap();
    assert!(core.has_pending_changes());
    assert!(core.apply(EnginePermissions::default()).await.is_err());
    assert_eq!(core.engine_info().unwrap().epoch, info.epoch);
    assert!(core.has_pending_changes());
    core.save_profile(saved).unwrap();
    assert!(!core.has_pending_changes());
    assert_eq!(core.applied_revision(), core.config_revision());

    let mut view = core.connection_view().unwrap();
    timeout(Duration::from_secs(8), view.wait_for(|view| view.online))
        .await
        .unwrap()
        .unwrap();
    let mut client = TcpStream::connect(("127.0.0.1", mixed_port)).await.unwrap();
    client.write_all(b"GET http://127.0.0.1:9/test HTTP/1.1\r\nHost: 127.0.0.1:9\r\nConnection: close\r\n\r\n").await.unwrap();
    let mut response = Vec::new();
    timeout(Duration::from_secs(8), client.read_to_end(&mut response))
        .await
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&response).contains("viabox-local-test"));

    let query = Query {
        outbound: Some(member_tag.clone()),
        ..Default::default()
    };
    timeout(Duration::from_secs(8), async {
        loop {
            if core.traffic_totals(&query).unwrap().download > 0 {
                break;
            }
            sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        core.traffic(&query, Dimension::Group)
            .unwrap()
            .iter()
            .any(|bucket| bucket.key.as_deref() == Some("group-3"))
    );
    let mut logs = api.logs().await.unwrap();
    assert!(logs.message().await.unwrap().is_some());
    api.close_all_connections().await.unwrap();

    let mut draft = core.profile().clone();
    let remote_source = draft.allocate_id().unwrap();
    draft.subscriptions.push(SubscriptionSource {
        id: remote_source,
        name: "via local proxy".into(),
        location: Location::Url("http://127.0.0.1:9/subscription.json".into()),
        update_interval_minutes: 60,
        download_route: DownloadRoute::ViaProxy,
        headers: Default::default(),
        updated_at_ms: None,
        usage: None,
        file_name: None,
        custom_order: false,
        nodes: Vec::new(),
    });
    core.save_profile(draft).unwrap();
    let refresh = core
        .refresh_subscription(remote_source, None)
        .await
        .unwrap();
    assert_eq!(refresh.active_nodes, 1);
    assert_eq!(refresh.usage.unwrap().total, Some(1024));

    let mut draft = core.profile().clone();
    let mut draft_only = draft.nodes()[0].clone();
    draft_only.id = draft.allocate_id().unwrap();
    draft_only.source = None;
    let draft_only_id = draft_only.id;
    draft.local_nodes.push(draft_only);
    draft.settings.test_url = "http://127.0.0.1:9/latency".into();
    draft.settings.download_test_url = "http://127.0.0.1:9/download".into();
    core.save_profile(draft).unwrap();
    assert!(core.has_pending_changes());
    core.set_mode(OutboundMode::Global).await.unwrap();
    assert!(core.has_pending_changes());
    for test in [NodeTest::Latency, NodeTest::Download] {
        let results = core
            .start_node_tests(vec![draft_only_id], test)
            .unwrap()
            .await
            .unwrap()
            .unwrap();
        assert_eq!(results[0].0, draft_only_id);
        assert!(*results[0].1.as_ref().unwrap() > 0);
        assert_eq!(core.engine_info().unwrap().epoch, info.epoch);
    }

    core.apply(EnginePermissions::default()).await.unwrap();
    let applied = core.engine_info().unwrap();
    assert_ne!(applied.epoch, info.epoch);
    assert!(!core.has_pending_changes());
    assert_eq!(
        core.api().unwrap().mode().await.unwrap().current_mode,
        "Global"
    );

    let mut updated = core.profile().clone();
    let new_port = free_port().await;
    updated.settings.api_port = new_port;
    core.save_profile(updated).unwrap();
    assert!(core.has_pending_changes());
    core.apply(EnginePermissions::default()).await.unwrap();
    let updated = core.engine_info().unwrap();
    assert_eq!(updated.api_address.port(), new_port);
    assert!(core.api().unwrap().version().await.is_ok());
    assert!(!core.has_pending_changes());

    let occupied = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut conflict = core.profile().clone();
    conflict.settings.api_port = occupied.local_addr().unwrap().port();
    core.save_profile(conflict).unwrap();
    let failure = core.apply(EnginePermissions::default()).await.unwrap_err();
    assert!(matches!(
        &failure,
        CoreError::Apply {
            recovery: viabox_core::Recovery::Restored,
            ..
        }
    ));
    let restored = core.engine_info().unwrap();
    assert_ne!(restored.epoch, updated.epoch);
    assert_eq!(restored.api_address.port(), new_port);

    let mut candidate = core.profile().clone();
    candidate.settings.api_port = new_port;
    candidate.settings.mixed_port = occupied.local_addr().unwrap().port();
    core.save_profile(candidate).unwrap();
    let failure = core.apply(EnginePermissions::default()).await.unwrap_err();
    assert!(
        matches!(
            &failure,
            CoreError::Apply {
                recovery: viabox_core::Recovery::Restored,
                ..
            }
        ),
        "{failure}"
    );
    assert_eq!(core.engine_info().unwrap().api_address.port(), new_port);
    assert_ne!(core.engine_info().unwrap().epoch, restored.epoch);
    assert!(core.has_pending_changes());
    assert_eq!(
        core.profile().settings.mixed_port,
        occupied.local_addr().unwrap().port()
    );
    core.stop().await.unwrap();
    assert!(TcpStream::connect(("127.0.0.1", mixed_port)).await.is_err());
    drop(core);
    let reopened = Core::open(options).unwrap();
    assert!(reopened.traffic_totals(&query).unwrap().download > 0);
    fixture_task.abort();
}

async fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .await
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

async fn serve_proxy_fixture(mut stream: TcpStream) -> io::Result<()> {
    let mut request = read_headers(&mut stream).await?;
    if request.starts_with(b"CONNECT ") {
        stream
            .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
            .await?;
        request = read_headers(&mut stream).await?;
    }
    let request = String::from_utf8_lossy(&request);
    let target = request.split_whitespace().nth(1).unwrap_or_default();
    let body = match target {
        "/rules.json" => r#"{"version":3,"rules":[{"domain":"example.test"}]}"#,
        "/subscription.json" => {
            r#"{"outbounds":[{"type":"http","tag":"Proxied","server":"127.0.0.1","server_port":9}]}"#
        }
        _ => "viabox-local-test",
    };
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nSubscription-Userinfo: upload=4; download=7; total=1024\r\nConnection: close\r\n\r\n{body}",
        body.len(),
    );
    stream.write_all(response.as_bytes()).await?;
    stream.shutdown().await
}

async fn read_headers(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut request = Vec::new();
    while !request.ends_with(b"\r\n\r\n") && request.len() < 8192 {
        request.push(stream.read_u8().await?);
    }
    Ok(request)
}

#[tokio::test]
async fn ordering_and_concurrent_refresh_survive_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("nodes.txt");
    let options = CoreOptions {
        data_dir: dir.path().to_owned(),
        sing_box: "unused".into(),
    };
    let mut core = Core::open(options.clone()).unwrap();
    let a = "trojan://pw@one.example#One";
    let b = "trojan://pw@two.example#Two";
    let c = "trojan://pw@three.example#Three";
    std::fs::write(&file, format!("{a}\n{b}")).unwrap();
    let (id, _) = core
        .save_subscription(None, source(0, file.clone()))
        .await
        .unwrap();
    std::fs::write(&file, format!("{b}\n{a}")).unwrap();
    core.refresh_subscription(id, None).await.unwrap();
    let nodes = core.profile().nodes();
    assert_eq!(nodes[0].name, "Two");
    let base = core.snapshot();
    let mut draft = core.profile().clone();
    draft.reorder_node(Some(id), nodes[1].id, nodes[0].id);
    let mut edited = nodes[1].clone();
    edited.name = "edited".into();
    draft.put_node(edited).unwrap();
    std::fs::write(&file, format!("{b}\n{c}\n{a}")).unwrap();
    core.refresh_subscription(id, None).await.unwrap();
    draft.rebase(&base, core.profile());
    core.save_profile(draft).unwrap();
    drop(core);
    let mut core = Core::open(options).unwrap();
    core.refresh_subscription(id, None).await.unwrap();
    assert_eq!(
        core.profile()
            .nodes()
            .into_iter()
            .map(|n| n.name)
            .collect::<Vec<_>>(),
        ["edited", "Two", "Three"]
    );
    let stale = core
        .subscription_request(Some(id), None, None)
        .unwrap()
        .run()
        .await
        .unwrap();
    let mut draft = core.profile().clone();
    draft.remove_subscription(id).unwrap();
    core.save_profile(draft).unwrap();
    assert!(core.commit_subscription(stale).is_err());
    assert!(core.profile().nodes().is_empty());
}

#[test]
fn config_preview_with_ten_thousand_nodes() {
    let mut p = Profile::default();
    for id in 1..=10000 {
        p.local_nodes.push(viabox_core::Node {
            id,
            name: id.to_string(),
            protocol: "Trojan".into(),
            server: "host.example".into(),
            port: 443,
            credential: "test".into(),
            cipher: String::new(),
            flow: String::new(),
            tls: None,
            transport: None,
            source: None,
            delay: None,
        });
    }
    let preview = p.preview(".").unwrap();
    assert!(preview.config["outbounds"].as_array().unwrap().len() >= 10000);
}

#[test]
fn rejected_edit_does_not_replace_the_saved_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: dir.path().to_owned(),
        sing_box: "unused".into(),
    };
    let mut core = Core::open(options.clone()).unwrap();
    let mut profile = Profile::default();
    profile.settings.tun.mtu = 1234;
    core.save_profile(profile).unwrap();
    let revision = core.revision();
    let mut bad = core.profile().clone();
    bad.settings.mixed_port = bad.settings.api_port;
    assert!(core.save_profile(bad).is_err());
    assert_eq!(core.revision(), revision);
    drop(core);
    let core = Core::open(options).unwrap();
    assert_eq!(core.profile().settings.tun.mtu, 1234);
    assert!(!core.profile().settings.tun_enabled);
    assert_ne!(
        core.profile().settings.mixed_port,
        core.profile().settings.api_port
    );
}
