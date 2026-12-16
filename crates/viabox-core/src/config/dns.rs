use super::*;

pub(super) fn dns_detour(profile: &Profile, nodes: &[Node]) -> Option<String> {
    let member = match profile.fallback {
        Outbound::Node(id) => Some(GroupMember::Node(id)),
        Outbound::Group(id) => Some(GroupMember::Group(id)),
        Outbound::Direct | Outbound::Block => None,
    };
    if let Some(member) = member
        && member.node(nodes, &profile.groups).is_some()
    {
        return Some(member_tag(member));
    }
    profile
        .global_group
        .map(GroupMember::Group)
        .filter(|member| member.node(nodes, &profile.groups).is_some())
        .map(|_| GLOBAL_TAG.to_owned())
}

pub(super) fn dns_config(
    profile: &Profile,
    remote_detour: Option<String>,
) -> Result<(Value, String, Option<String>), String> {
    let settings = &profile.settings.dns;
    let mut servers = Vec::new();
    if settings.enabled {
        for (index, address) in settings.servers.iter().enumerate() {
            servers.push((
                address.as_str(),
                dns_endpoint(address, format!("dns-{}", index + 1))?,
            ));
        }
    }

    if servers.is_empty() {
        servers.push(("local", json!({"type":"local","tag":"dns-local"})));
    }

    let tag_for = |name: &str| {
        servers
            .iter()
            .find(|(address, _)| *address == name)
            .and_then(|(_, value)| value["tag"].as_str())
            .map(str::to_owned)
    };
    let default = settings
        .default_server
        .as_deref()
        .filter(|_| settings.enabled)
        .map(tag_for)
        .unwrap_or_else(|| servers[0].1["tag"].as_str().map(str::to_owned))
        .ok_or("default DNS server is missing")?;
    let proxy = settings
        .proxy_server
        .as_deref()
        .filter(|_| settings.enabled)
        .map(|address| tag_for(address).ok_or("proxy DNS server is missing"))
        .transpose()?;
    let bootstrap = settings
        .bootstrap_server
        .as_deref()
        .filter(|_| settings.enabled)
        .map(|address| {
            let server = servers
                .iter()
                .find(|(key, _)| *key == address)
                .ok_or("bootstrap DNS server is missing")?;
            if server.1.get("domain_resolver").is_some() {
                return Err("bootstrap DNS must use an IP address or local DNS");
            }
            Ok(server.1["tag"].as_str().unwrap_or("dns-local").to_owned())
        })
        .transpose()?;
    let remote = settings
        .remote_server
        .as_deref()
        .filter(|_| settings.enabled);
    let remote_tag = remote.and_then(tag_for);
    if remote.is_some() && remote_tag.is_none() {
        return Err("remote DNS server is missing".into());
    }
    let remote_tag = remote_tag.filter(|tag| {
        servers
            .iter()
            .any(|(_, server)| server["tag"] == tag.as_str() && server["type"] != "local")
    });
    let use_remote = remote_tag.is_some() && remote_detour.is_some();
    let keep_direct_version = remote_tag.as_ref().is_some_and(|tag| {
        tag == &default || Some(tag) == proxy.as_ref() || Some(tag) == bootstrap.as_ref()
    });
    let final_server = match remote_tag.as_deref() {
        Some(_) if use_remote && keep_direct_version => "viabox-remote-dns",
        Some(tag) if use_remote => tag,
        _ => &default,
    };

    let domain_rules = if settings.enabled {
        crate::routing::dns_rules(profile, |address| {
            if use_remote && keep_direct_version && Some(address) == remote {
                Some(final_server.to_owned())
            } else {
                tag_for(address)
            }
        })?
    } else {
        Vec::new()
    };

    let mut values = Vec::new();
    let mut system_resolver = false;

    for (_, mut server) in servers {
        if let Some(resolver) = server.get_mut("domain_resolver") {
            if let Some(bootstrap) = &bootstrap {
                *resolver = json!(bootstrap);
            } else {
                system_resolver = true;
            }
        }
        values.push(server);
    }

    if let Some((remote_tag, detour)) = remote_tag.as_ref().zip(remote_detour)
        && let Some(server) = values
            .iter_mut()
            .find(|server| server["tag"] == remote_tag.as_str())
    {
        if keep_direct_version {
            let mut server = server.clone();
            server["tag"] = json!(final_server);
            server["detour"] = json!(detour);
            values.push(server);
        } else {
            server["detour"] = json!(detour);
        }
    }

    if system_resolver {
        values.push(json!({"type":"local","tag":"system-resolver"}));
    }

    let mut rules = Vec::new();
    if settings.enabled && !settings.hosts.is_empty() {
        values.push(json!({"type":"hosts","tag":"viabox-hosts","predefined":settings.hosts}));
        let domains: Vec<_> = settings.hosts.keys().collect();
        rules.push(json!({"domain":domains,"preferred_by":"viabox-hosts","action":"route","server":"viabox-hosts"}));
    }

    if use_remote {
        rules.push(json!({"clash_mode":"Direct","action":"route","server":default}));
    }

    rules.extend(domain_rules);
    let mut dns = json!({
        "servers":values,"rules":rules,"final":final_server,"strategy":settings.strategy,
        "disable_cache":!settings.cache,"reverse_mapping":settings.reverse_mapping
    });

    if settings.cache {
        dns["cache_capacity"] = json!(settings.cache_capacity);
    }
    Ok((dns, default, proxy))
}

pub fn dns_endpoint(address: &str, tag: String) -> Result<Value, String> {
    if matches!(address, "local" | "local://" | "system") {
        return Ok(json!({"type":"local","tag":tag}));
    }

    if let Ok(ip) = address.parse::<IpAddr>() {
        return Ok(json!({"type":"udp","tag":tag,"server":ip}));
    }

    let input = if address.contains("://") {
        address.to_owned()
    } else {
        format!("udp://{address}")
    };

    let url = Url::parse(&input).map_err(|_| "invalid DNS server address")?;
    let kind = url.scheme();

    if !matches!(kind, "udp" | "tcp" | "tls" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
    {
        return Err("unsupported DNS server address".into());
    }

    if !matches!(url.path(), "" | "/") && kind != "https" {
        return Err("only HTTPS DNS servers accept a path".into());
    }

    let host = match url.host() {
        Some(Host::Domain(host)) => host.to_owned(),
        Some(Host::Ipv4(ip)) => ip.to_string(),
        Some(Host::Ipv6(ip)) => ip.to_string(),
        _ => return Err("missing DNS server host".into()),
    };

    let mut server = json!({"type":kind,"tag":tag,"server":host});
    if let Some(port) = url.port() {
        server["server_port"] = json!(port);
    }

    if kind == "https" && !matches!(url.path(), "" | "/") {
        server["path"] = json!(url.path());
    }

    if host.parse::<IpAddr>().is_err() {
        server["domain_resolver"] = json!("system-resolver");
    }
    Ok(server)
}
