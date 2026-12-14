use base64::{Engine, engine::general_purpose};
use percent_encoding::percent_decode_str;
use serde_json::{Map, Value, json};
use url::Url;

#[derive(Clone, Debug, PartialEq)]
pub struct ImportedNode {
    pub name: String,
    pub outbound: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub entry: usize,
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    SingBoxJson,
    ShareLinks,
    ClashYaml,
}

#[derive(Clone, Debug)]
pub struct Subscription {
    pub format: Format,
    pub nodes: Vec<ImportedNode>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("subscription is empty or uses an unknown format")]
    UnknownFormat,
    #[error("invalid sing-box JSON subscription")]
    Json,
    #[error("invalid Clash YAML proxy list")]
    Yaml,
}

pub fn parse(content: &str) -> Result<Subscription, Error> {
    let content = content.trim_start_matches('\u{feff}').trim();
    if content.starts_with(['{', '[']) {
        let json: Value = serde_json::from_str(content).map_err(|_| Error::Json)?;
        if json.get("proxies").is_some() {
            return parse_yaml(json);
        }
        let entries = json.get("outbounds").unwrap_or(&json);
        let mut result = subscription(Format::SingBoxJson);
        if let Some(entries) = entries.as_array() {
            for (index, entry) in entries.iter().enumerate() {
                collect(&mut result, index, native_node(entry.clone()));
            }
        } else if json.get("type").is_some() {
            collect(&mut result, 0, native_node(json));
        } else {
            return Err(Error::Json);
        }
        return Ok(result);
    }

    if content
        .lines()
        .any(|line| line.trim_start().starts_with("proxies:"))
    {
        return parse_yaml(serde_yaml::from_str(content).map_err(|_| Error::Yaml)?);
    }

    if content.contains("://") {
        return Ok(parse_links(content));
    }
    if let Ok(decoded) = decode_base64(content)
        && decoded.contains("://")
    {
        return Ok(parse_links(&decoded));
    }
    Err(Error::UnknownFormat)
}

fn subscription(format: Format) -> Subscription {
    Subscription {
        format,
        nodes: Vec::new(),
        diagnostics: Vec::new(),
    }
}

fn collect(subscription: &mut Subscription, index: usize, result: Result<ImportedNode, String>) {
    match result {
        Ok(node) => subscription.nodes.push(node),
        Err(reason) => subscription.diagnostics.push(Diagnostic {
            entry: index + 1,
            reason,
        }),
    }
}

fn native_node(mut outbound: Value) -> Result<ImportedNode, String> {
    let protocol = outbound["type"].as_str().ok_or("missing outbound type")?;
    if matches!(
        protocol,
        "direct" | "block" | "dns" | "selector" | "urltest"
    ) {
        return Err("entry is not a proxy node".into());
    }
    let server = outbound["server"]
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or("missing server address")?;
    let server_port = port(&outbound["server_port"])?;
    let name = outbound["tag"]
        .as_str()
        .filter(|tag| !tag.is_empty())
        .unwrap_or(server)
        .to_owned();
    outbound["server_port"] = json!(server_port);
    Ok(ImportedNode { name, outbound })
}

fn parse_yaml(value: Value) -> Result<Subscription, Error> {
    let list = value["proxies"].as_array().ok_or(Error::Yaml)?;
    let mut result = subscription(Format::ClashYaml);
    for (index, proxy) in list.iter().enumerate() {
        collect(&mut result, index, clash_node(proxy));
    }
    Ok(result)
}

fn clash_node(proxy: &Value) -> Result<ImportedNode, String> {
    let source = proxy.as_object().ok_or("proxy must be an object")?;
    let protocol = text(source, "type").unwrap_or_default();
    let kind = match protocol {
        "ss" => "shadowsocks",
        "socks5" => "socks",
        "hy2" => "hysteria2",
        "https" => "http",
        "vless" | "vmess" | "trojan" | "hysteria2" | "anytls" | "socks" | "http" => protocol,
        _ => return Err("unsupported Clash proxy protocol".into()),
    };
    let server = required(source, "server")?;
    let mut outbound = json!({"type":kind,"server":server,"server_port":port(&proxy["port"])?});
    outbound["tag"] = json!(text(source, "name").unwrap_or(server));

    match kind {
        "vless" | "vmess" => outbound["uuid"] = json!(required(source, "uuid")?),
        "shadowsocks" | "trojan" | "hysteria2" | "anytls" => {
            outbound["password"] = json!(required(source, "password")?);
        }
        _ => {
            copy_text(source, "username", &mut outbound, "username");
            copy_text(source, "password", &mut outbound, "password");
        }
    }
    match kind {
        "shadowsocks" => {
            outbound["method"] = json!(required(source, "cipher")?);
            copy_text(source, "plugin", &mut outbound, "plugin");
            if let Some(options) = source.get("plugin-opts") {
                outbound["plugin_opts"] = json!(plugin_options(options)?);
            }
        }
        "vless" => {
            copy_text(source, "flow", &mut outbound, "flow");
            copy_text(source, "packet-encoding", &mut outbound, "packet_encoding");
        }
        "vmess" => {
            copy_text(source, "cipher", &mut outbound, "security");
            if let Some(id) = source.get("alterId") {
                outbound["alter_id"] = json!(id.as_u64().ok_or("invalid VMess alterId")?);
            }
            copy_text(source, "packet-encoding", &mut outbound, "packet_encoding");
        }
        "hysteria2" => {
            if let Some(obfs) = text(source, "obfs") {
                outbound["obfs"] =
                    json!({"type":obfs,"password":required(source,"obfs-password")?});
            }
        }
        _ => {}
    }

    let reality = source
        .get("reality-opts")
        .filter(|reality| !reality.is_null());
    let tls = matches!(
        protocol,
        "https" | "trojan" | "hysteria2" | "hy2" | "anytls"
    ) || source.get("tls").and_then(Value::as_bool) == Some(true)
        || reality.is_some();
    if tls {
        let mut options = json!({"enabled":true});
        if let Some(name) = text(source, "servername").or_else(|| text(source, "sni")) {
            options["server_name"] = json!(name);
        }
        if let Some(insecure) = source.get("skip-cert-verify").and_then(Value::as_bool) {
            options["insecure"] = json!(insecure);
        }
        if let Some(alpn) = source.get("alpn") {
            options["alpn"] = alpn.clone();
        }
        if let Some(fingerprint) = text(source, "client-fingerprint") {
            options["utls"] = json!({"enabled":true,"fingerprint":fingerprint});
        }
        if let Some(reality) = reality {
            let reality = reality.as_object().ok_or("invalid Reality options")?;
            options["reality"] =
                json!({"enabled":true,"public_key":required(reality,"public-key")?});
            copy_text(reality, "short-id", &mut options["reality"], "short_id");
            if reality
                .keys()
                .any(|key| !matches!(key.as_str(), "public-key" | "short-id"))
            {
                return Err("unsupported Reality option".into());
            }
        }
        outbound["tls"] = options;
    }

    let network = text(source, "network").unwrap_or("tcp");
    match network {
        "tcp" => {}
        "ws" => {
            let mut transport = json!({"type":"ws"});
            if let Some(options) = source.get("ws-opts") {
                let options = options.as_object().ok_or("invalid WebSocket options")?;
                copy_text(options, "path", &mut transport, "path");
                for (from, to) in [
                    ("headers", "headers"),
                    ("max-early-data", "max_early_data"),
                    ("early-data-header-name", "early_data_header_name"),
                ] {
                    if let Some(value) = options.get(from) {
                        transport[to] = value.clone();
                    }
                }
                if options.keys().any(|key| {
                    !matches!(
                        key.as_str(),
                        "path" | "headers" | "max-early-data" | "early-data-header-name"
                    )
                }) {
                    return Err("unsupported WebSocket option".into());
                }
            }
            outbound["transport"] = transport;
        }
        "grpc" => {
            let mut transport = json!({"type":"grpc"});
            if let Some(options) = source.get("grpc-opts") {
                let options = options.as_object().ok_or("invalid gRPC options")?;
                copy_text(options, "grpc-service-name", &mut transport, "service_name");
                if options.keys().any(|key| key != "grpc-service-name") {
                    return Err("unsupported gRPC option".into());
                }
            }
            outbound["transport"] = transport;
        }
        _ => return Err("unsupported Clash transport".into()),
    }
    if source.keys().any(|key| {
        !matches!(
            key.as_str(),
            "name"
                | "type"
                | "server"
                | "port"
                | "password"
                | "username"
                | "uuid"
                | "cipher"
                | "alterId"
                | "network"
                | "udp"
                | "flow"
                | "packet-encoding"
                | "tls"
                | "sni"
                | "servername"
                | "skip-cert-verify"
                | "alpn"
                | "client-fingerprint"
                | "reality-opts"
                | "ws-opts"
                | "grpc-opts"
                | "plugin"
                | "plugin-opts"
                | "obfs"
                | "obfs-password"
        )
    }) {
        return Err("unsupported Clash proxy option".into());
    }
    if source.get("udp").and_then(Value::as_bool) == Some(false)
        && matches!(kind, "shadowsocks" | "vless" | "vmess" | "trojan")
    {
        outbound["network"] = json!("tcp");
    }
    native_node(outbound)
}

fn plugin_options(value: &Value) -> Result<String, String> {
    match value {
        Value::String(options) => Ok(options.clone()),
        Value::Object(options) => {
            let mut args = Vec::new();
            for (key, value) in options {
                let option = match value {
                    Value::Bool(true) => key.clone(),
                    Value::Bool(false) => continue,
                    Value::String(value) if !value.contains(';') => format!("{key}={value}"),
                    Value::Number(value) => format!("{key}={value}"),
                    _ => return Err("unsupported Shadowsocks plugin option".into()),
                };
                args.push(option);
            }
            Ok(args.join(";"))
        }
        _ => Err("invalid Shadowsocks plugin options".into()),
    }
}

fn parse_links(content: &str) -> Subscription {
    let mut result = subscription(Format::ShareLinks);
    for (index, line) in content.lines().enumerate() {
        let line = line.trim();
        if !line.is_empty() && !line.starts_with('#') {
            collect(&mut result, index, share_link(line));
        }
    }
    result
}

fn share_link(link: &str) -> Result<ImportedNode, String> {
    if let Some(data) = link.strip_prefix("vmess://")
        && let Ok(decoded) = decode_base64(data)
        && decoded.trim_start().starts_with('{')
    {
        return vmess_link(&decoded);
    }
    if let Some(data) = link.strip_prefix("ss://") {
        return shadowsocks_link(data);
    }
    let url = Url::parse(link).map_err(|_| "invalid share link")?;
    let scheme = url.scheme();
    let protocol = match scheme {
        "vless" | "vmess" | "trojan" | "hysteria2" | "anytls" | "http" => scheme,
        "hy2" => "hysteria2",
        "https" => "http",
        "socks" | "socks5" | "socks5h" => "socks",
        _ => return Err("unsupported share link protocol".into()),
    };
    let mut outbound = url_node(&url, protocol)?;
    match protocol {
        "vless" | "vmess" => outbound["uuid"] = json!(credential(&url)?),
        "trojan" | "hysteria2" | "anytls" => outbound["password"] = json!(credential(&url)?),
        _ => {
            if !url.username().is_empty() {
                outbound["username"] = json!(decode(url.username())?);
            }
            if let Some(password) = url.password() {
                outbound["password"] = json!(decode(password)?);
            }
        }
    }
    let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
    let param = |key: &str| {
        params
            .get(key)
            .map(|value| value.as_ref())
            .filter(|value| !value.is_empty())
    };
    let security = param("security").unwrap_or_default();
    let tls = matches!(scheme, "https" | "trojan" | "hysteria2" | "hy2" | "anytls")
        || matches!(security, "tls" | "reality");
    if !matches!(security, "" | "none" | "tls" | "reality") {
        return Err("unsupported link security".into());
    }
    if tls {
        let mut options = json!({"enabled":true});
        if let Some(sni) = param("sni").or_else(|| param("peer")) {
            options["server_name"] = json!(sni);
        }
        if let Some(alpn) = param("alpn") {
            options["alpn"] = json!(alpn.split(',').collect::<Vec<_>>());
        }
        if let Some(fingerprint) = param("fp") {
            options["utls"] = json!({"enabled":true,"fingerprint":fingerprint});
        }
        if param("allowInsecure")
            .or_else(|| param("insecure"))
            .is_some_and(|value| matches!(value, "1" | "true"))
        {
            options["insecure"] = json!(true);
        }
        if security == "reality" {
            options["reality"] = json!({"enabled":true,"public_key":param("pbk").ok_or("missing Reality public key")?});
            if let Some(short_id) = param("sid") {
                options["reality"]["short_id"] = json!(short_id);
            }
        }
        outbound["tls"] = options;
    }
    if protocol == "vmess" {
        outbound["security"] = json!(param("encryption").unwrap_or("auto"));
    }
    if protocol == "vless" {
        if param("encryption").is_some_and(|encryption| encryption != "none") {
            return Err("unsupported VLESS encryption".into());
        }
        if let Some(flow) = param("flow") {
            outbound["flow"] = json!(flow);
        }
        if let Some(encoding) = param("packetEncoding") {
            outbound["packet_encoding"] = json!(encoding);
        }
    }
    if protocol == "hysteria2"
        && let Some(obfs) = param("obfs")
    {
        outbound["obfs"] = json!({"type":obfs,"password":param("obfs-password").ok_or("missing obfuscation password")?});
    }
    if param("pinSHA256").or_else(|| param("pin-sha256")).is_some() {
        return Err("unsupported TLS pin encoding".into());
    }
    if param("headerType").is_some_and(|kind| kind != "none") {
        return Err("unsupported share link transport header".into());
    }
    if param("type") == Some("grpc") && param("mode").is_some_and(|mode| mode != "gun") {
        return Err("unsupported gRPC transport mode".into());
    }
    let transport = transport(
        param("type").unwrap_or("tcp"),
        param("path"),
        param("host"),
        param("serviceName"),
    )?;
    if let Some(value) = transport {
        if !matches!(protocol, "vless" | "vmess" | "trojan") {
            return Err("protocol does not support this transport".into());
        }
        outbound["transport"] = value;
    }
    native_node(outbound)
}

fn vmess_link(decoded: &str) -> Result<ImportedNode, String> {
    let source: Value = serde_json::from_str(decoded).map_err(|_| "invalid VMess payload")?;
    let source = source.as_object().ok_or("invalid VMess payload")?;
    let server = required(source, "add")?;
    let network = text(source, "net").unwrap_or("tcp");
    if network == "tcp" && text(source, "type").is_some_and(|kind| kind != "none") {
        return Err("unsupported VMess TCP header".into());
    }
    let mut outbound = json!({
        "type":"vmess","tag":text(source,"ps").unwrap_or(server),"server":server,
        "server_port":port(source.get("port").ok_or("missing server port")?)?,
        "uuid":required(source,"id")?,"security":text(source,"scy").unwrap_or("auto")
    });
    if let Some(alter_id) = source.get("aid").filter(|value| !value.is_null()) {
        outbound["alter_id"] = json!(
            alter_id
                .as_u64()
                .or_else(|| alter_id.as_str()?.parse().ok())
                .ok_or("invalid VMess alterId")?
        );
    }
    if text(source, "tls") == Some("tls") {
        let mut tls = json!({"enabled":true});
        copy_text(source, "sni", &mut tls, "server_name");
        if let Some(fp) = text(source, "fp") {
            tls["utls"] = json!({"enabled":true,"fingerprint":fp});
        }
        if let Some(alpn) = text(source, "alpn") {
            tls["alpn"] = json!(alpn.split(',').collect::<Vec<_>>());
        }
        outbound["tls"] = tls;
    }
    if let Some(value) = transport(
        network,
        text(source, "path"),
        text(source, "host"),
        text(source, "path"),
    )? {
        outbound["transport"] = value;
    }
    native_node(outbound)
}

fn shadowsocks_link(data: &str) -> Result<ImportedNode, String> {
    let (address, fragment) = data.split_once('#').unwrap_or((data, ""));
    let address = if address.contains('@') {
        address.to_owned()
    } else {
        decode_base64(address)?
    };
    let (userinfo, server) = address
        .rsplit_once('@')
        .ok_or("missing Shadowsocks server")?;
    let userinfo = decode(userinfo)?;
    let credential = if userinfo.contains(':') {
        userinfo
    } else {
        decode_base64(&userinfo)?
    };
    let (method, password) = credential
        .split_once(':')
        .ok_or("invalid Shadowsocks credential")?;
    if method.is_empty() || password.is_empty() {
        return Err("invalid Shadowsocks credential".into());
    }
    let url = Url::parse(&format!("ss://{server}#{fragment}"))
        .map_err(|_| "invalid Shadowsocks server")?;
    let mut outbound = url_node(&url, "shadowsocks")?;
    outbound["method"] = json!(method);
    outbound["password"] = json!(password);
    if let Some((_, plugin)) = url.query_pairs().find(|(key, _)| key == "plugin") {
        let (name, options) = plugin.split_once(';').unwrap_or((&plugin, ""));
        if name.is_empty() {
            return Err("invalid Shadowsocks plugin".into());
        }
        outbound["plugin"] = json!(name);
        if !options.is_empty() {
            outbound["plugin_opts"] = json!(options);
        }
    }
    native_node(outbound)
}

fn url_node(url: &Url, protocol: &str) -> Result<Value, String> {
    let server = url
        .host_str()
        .filter(|host| !host.is_empty())
        .ok_or("missing server address")?
        .trim_matches(['[', ']']);
    let port = url
        .port_or_known_default()
        .or(match protocol {
            "trojan" | "hysteria2" | "anytls" => Some(443),
            "socks" => Some(1080),
            _ => None,
        })
        .filter(|port| *port > 0)
        .ok_or("missing or invalid server port")?;
    let name = url
        .fragment()
        .filter(|value| !value.is_empty())
        .map(decode)
        .transpose()?;
    Ok(
        json!({"type":protocol,"tag":name.as_deref().unwrap_or(server),"server":server,"server_port":port}),
    )
}

fn transport(
    kind: &str,
    path: Option<&str>,
    host: Option<&str>,
    service: Option<&str>,
) -> Result<Option<Value>, String> {
    match kind {
        "" | "tcp" | "raw" => Ok(None),
        "ws" => {
            let mut value = json!({"type":"ws","path":path.unwrap_or("/")});
            if let Some(host) = host {
                value["headers"] = json!({"Host":host});
            }
            Ok(Some(value))
        }
        "grpc" => Ok(Some(
            json!({"type":"grpc","service_name":service.unwrap_or_default()}),
        )),
        _ => Err("unsupported share link transport".into()),
    }
}

fn credential(url: &Url) -> Result<String, String> {
    if url.username().is_empty() {
        return Err("missing credential".into());
    }
    let mut value = decode(url.username())?;
    if let Some(password) = url.password() {
        value.push(':');
        value.push_str(&decode(password)?);
    }
    Ok(value)
}

fn text<'a>(source: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    source.get(key)?.as_str().filter(|value| !value.is_empty())
}

fn required<'a>(source: &'a Map<String, Value>, key: &'static str) -> Result<&'a str, String> {
    text(source, key).ok_or_else(|| format!("missing or invalid {key}"))
}

fn copy_text(source: &Map<String, Value>, from: &str, target: &mut Value, to: &str) {
    if let Some(value) = text(source, from) {
        target[to] = json!(value);
    }
}

fn port(value: &Value) -> Result<u16, String> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.parse().ok())
        .and_then(|n| u16::try_from(n).ok())
        .filter(|port| *port > 0)
        .ok_or_else(|| "invalid server port".into())
}

fn decode(value: &str) -> Result<String, String> {
    percent_decode_str(value)
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| "invalid percent-encoded text".into())
}

fn decode_base64(value: &str) -> Result<String, String> {
    let compact: String = value
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    let compact = compact.trim_end_matches('=');
    let bytes = general_purpose::STANDARD_NO_PAD
        .decode(compact)
        .or_else(|_| general_purpose::URL_SAFE_NO_PAD.decode(compact))
        .map_err(|_| "invalid Base64 input")?;
    String::from_utf8(bytes).map_err(|_| "invalid UTF-8 in Base64 input".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_yaml_and_ignores_top_level_groups() {
        let document = "proxies:\n  - {name: US, type: ss, server: example.test, port: 443, password: secret, cipher: aes-128-gcm}\nproxy-groups: []";
        let list = parse(document).unwrap();
        assert_eq!(list.format, Format::ClashYaml);
        assert_eq!(list.nodes[0].outbound["method"], "aes-128-gcm");
    }

    #[test]
    fn parses_base64_lists_and_reports_only_safe_diagnostics() {
        let content = "trojan://secret@server.example:443#Trojan\nunknown://redacted";
        let list = parse(&general_purpose::URL_SAFE_NO_PAD.encode(content)).unwrap();
        assert_eq!(list.nodes[0].name, "Trojan");
        assert_eq!(list.diagnostics[0].entry, 2);
        assert!(!list.diagnostics[0].reason.contains("redacted"));
    }

    #[test]
    fn keeps_native_options_and_decodes_sip002() {
        let native = json!({"outbounds":[{"type":"anytls","tag":"EU","server":"a.test",
            "server_port":443,"password":"test","idle_session_timeout":"45s"}]});
        let result = parse(&native.to_string()).unwrap();
        assert_eq!(result.nodes[0].outbound["idle_session_timeout"], "45s");
        let result = parse("ss://YWVzLTEyOC1nY206cGFzczpvcmQ@[::1]:443#A%20B").unwrap();
        assert_eq!(result.nodes[0].name, "A B");
        assert_eq!(result.nodes[0].outbound["password"], "pass:ord");
    }
}
