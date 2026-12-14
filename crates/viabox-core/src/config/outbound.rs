use super::*;

pub(crate) fn speed_test_config(
    profile: &Profile,
    tags: &[String],
    port: u16,
    password: &str,
) -> Result<Value, String> {
    let (mut dns, default_resolver, proxy_resolver) = dns_config(profile, None)?;
    if let Some(rules) = dns["rules"].as_array_mut() {
        rules.retain(|rule| rule["server"] == "viabox-hosts");
    }

    let mut outbounds = build_outbounds(profile, proxy_resolver.as_deref())?;
    let mut required: HashSet<_> = tags.iter().cloned().collect();
    required.insert("direct".to_owned());
    let mut pending = tags.to_vec();

    while let Some(tag) = pending.pop() {
        if let Some(detour) = outbounds
            .iter()
            .find(|outbound| outbound["tag"] == tag)
            .and_then(|outbound| outbound["detour"].as_str())
            && required.insert(detour.to_owned())
        {
            pending.push(detour.to_owned());
        }
    }
    outbounds.retain(|outbound| {
        outbound["tag"]
            .as_str()
            .is_some_and(|tag| required.contains(tag))
    });
    let users: Vec<_> = tags
        .iter()
        .map(|tag| json!({"username":tag,"password":password}))
        .collect();
    let mut rules: Vec<_> = tags
        .iter()
        .map(|tag| json!({"auth_user":tag,"action":"route","outbound":tag}))
        .collect();
    rules.push(json!({"action":"reject"}));

    Ok(json!({
        "log":{"level":"warn"},
        "inbounds":[{
            "type":"mixed","tag":MIXED_TAG,"listen":"127.0.0.1","listen_port":port,
            "users":users
        }],
        "outbounds":outbounds,
        "dns":dns,
        "route":{
            "rules":rules,
            "default_domain_resolver":default_resolver,
            "auto_detect_interface":profile.settings.tun_enabled && profile.settings.tun.auto_route
        }
    }))
}

pub(super) fn build_outbounds(
    profile: &Profile,
    resolver: Option<&str>,
) -> Result<Vec<Value>, String> {
    let mut outbounds = vec![json!({"type":"direct","tag":"direct"})];

    for node in &profile.local_nodes {
        let mut outbound = node_config(node)?;
        apply_resolver(&mut outbound, resolver);
        outbounds.push(outbound);
    }

    for source in &profile.subscriptions {
        let mut tags = HashMap::new();
        for node in source
            .nodes
            .iter()
            .filter(|node| node.present && !node.hidden)
        {
            if let Some(tag) = node.outbound["tag"].as_str() {
                tags.entry(tag)
                    .and_modify(|id| *id = None)
                    .or_insert(Some(node.id));
            }
        }

        for imported in source
            .nodes
            .iter()
            .filter(|node| node.present && !node.hidden)
        {
            let mut outbound = imported.outbound.clone();
            if let Some(edited) = &imported.edited {
                let mut edited = edited.clone();
                edited.id = imported.id;
                let original = node_from_outbound(&imported.outbound, &imported.original_name);
                if !edited.protocol.eq_ignore_ascii_case(&original.protocol) {
                    outbound = node_config(&edited)?;
                } else {
                    let current = node_config(&edited)?;
                    if let Ok(previous) = node_config(&original) {
                        apply_node_edits(&mut outbound, &previous, &current);
                    } else {
                        outbound = current;
                    }
                }
            }
            let outbound = outbound
                .as_object_mut()
                .ok_or("invalid stored subscription outbound")?;
            outbound.insert(
                "tag".into(),
                json!(member_tag(GroupMember::Node(imported.id))),
            );
            if let Some(detour) = outbound.get("detour").and_then(Value::as_str)
                && let Some(Some(id)) = tags.get(detour)
            {
                outbound.insert("detour".into(), json!(member_tag(GroupMember::Node(*id))));
            }
            let mut outbound = Value::Object(outbound.clone());
            apply_resolver(&mut outbound, resolver);
            outbounds.push(outbound);
        }
    }
    Ok(outbounds)
}

fn apply_node_edits(outbound: &mut Value, previous: &Value, current: &Value) {
    if let (Some(outbound), Some(previous), Some(current)) = (
        outbound.as_object_mut(),
        previous.as_object(),
        current.as_object(),
    ) {
        for (key, value) in previous {
            if matches!(key.as_str(), "tls" | "transport")
                && current.get(key).is_some()
                && outbound.contains_key(key)
                && previous.get(key).and_then(|v| v.get("type"))
                    == current.get(key).and_then(|v| v.get("type"))
            {
                apply_node_edits(outbound.get_mut(key).unwrap(), value, &current[key]);
            } else if current.get(key).is_none() {
                outbound.remove(key);
            } else if value != &current[key] {
                outbound.insert(key.clone(), current[key].clone());
            }
        }

        for (key, value) in current {
            if !previous.contains_key(key) {
                outbound.insert(key.clone(), value.clone());
            }
        }
    }
}

fn apply_resolver(outbound: &mut Value, resolver: Option<&str>) {
    if let Some(resolver) = resolver
        && outbound.get("domain_resolver").is_none()
        && outbound["server"]
            .as_str()
            .is_some_and(|server| server.parse::<IpAddr>().is_err())
    {
        outbound["domain_resolver"] = json!(resolver);
    }
}

fn node_config(node: &Node) -> Result<Value, String> {
    let protocol = node.protocol.to_ascii_lowercase();
    if node.name.trim().is_empty() || node.server.trim().is_empty() || node.port == 0 {
        return Err(format!("node {} needs a name, server and port", node.id));
    }
    let mut config = json!({
        "type":protocol,"tag":member_tag(GroupMember::Node(node.id)),
        "server":node.server,"server_port":node.port
    });

    match protocol.as_str() {
        "vless" | "vmess" if !node.credential.is_empty() => config["uuid"] = json!(node.credential),
        "shadowsocks" | "trojan" | "hysteria2" | "anytls" if !node.credential.is_empty() => {
            config["password"] = json!(node.credential);
        }
        "http" | "socks" => {
            if !node.credential.is_empty() {
                config["password"] = json!(node.credential);
            }
        }
        _ => {
            return Err(format!(
                "unsupported protocol or missing credential for node {}",
                node.id
            ));
        }
    }

    if protocol == "shadowsocks" {
        if node.cipher.is_empty() {
            return Err(format!("node {} needs a Shadowsocks method", node.id));
        }
        config["method"] = json!(node.cipher);
    }

    if protocol == "vmess" {
        config["security"] = json!(if node.cipher.is_empty() {
            "auto"
        } else {
            &node.cipher
        });
    }

    if protocol == "vless" && !node.flow.is_empty() {
        config["flow"] = json!(node.flow);
    }

    if let Some(tls) = &node.tls {
        let mut options = json!({"enabled":true,"insecure":tls.insecure});
        if !tls.server_name.is_empty() {
            options["server_name"] = json!(tls.server_name);
        }
        if !tls.fingerprint.is_empty() {
            options["utls"] = json!({"enabled":true,"fingerprint":tls.fingerprint});
        }
        if let Some(reality) = &tls.reality {
            options["reality"] =
                json!({"enabled":true,"public_key":reality.public_key,"short_id":reality.short_id});
        }
        config["tls"] = options;
    } else if matches!(protocol.as_str(), "trojan" | "hysteria2" | "anytls") {
        config["tls"] = json!({"enabled":true});
    }

    if let Some(transport) = &node.transport {
        config["transport"] = match transport {
            NodeTransport::WebSocket { path, host } => {
                let mut options = json!({"type":"ws","path":path});
                if !host.is_empty() {
                    options["headers"] = json!({"Host":host});
                }
                options
            }
            NodeTransport::Grpc { service_name } => {
                json!({"type":"grpc","service_name":service_name})
            }
        };
    }

    Ok(config)
}
