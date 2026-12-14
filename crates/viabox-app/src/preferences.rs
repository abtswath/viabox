use std::{collections::BTreeMap, net::IpAddr};

use serde_json::Value;
use url::Host;

pub(crate) const CONFIG_VERSION: &str = "1.14";

pub(crate) fn dns_endpoint(value: &str) -> Result<Value, String> {
    viabox_core::dns_endpoint(value, "default".into())
}

pub(crate) fn parse_hosts(text: &str) -> Result<BTreeMap<String, Vec<IpAddr>>, String> {
    let mut hosts = BTreeMap::<_, Vec<_>>::new();
    for (index, line) in text.lines().enumerate() {
        let line = line.split_once('#').map_or(line, |(value, _)| value);
        let mut entries = line.split_whitespace();
        let Some(name) = entries.next() else {
            continue;
        };

        let domain = match Host::parse(name.trim_end_matches('.')) {
            Ok(Host::Domain(domain))
                if domain.split('.').all(|label| {
                    !label.is_empty()
                        && label.bytes().all(|byte| {
                            byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'
                        })
                }) =>
            {
                domain.to_ascii_lowercase()
            }
            _ => {
                return Err(rust_i18n::t!("preferences.host_domain", line = index + 1).into_owned());
            }
        };

        let addresses = hosts.entry(domain).or_default();
        let mut has_address = false;
        for entry in entries {
            let address = entry
                .parse::<IpAddr>()
                .map_err(|_| rust_i18n::t!("preferences.host_ip", line = index + 1).into_owned())?;
            if !addresses.contains(&address) {
                addresses.push(address);
            }
            has_address = true;
        }

        if !has_address {
            return Err(rust_i18n::t!("preferences.host_missing", line = index + 1).into_owned());
        }
    }
    Ok(hosts)
}

pub(crate) fn cidr(text: &str) -> Result<(), String> {
    viabox_core::cidr(text).map_err(super::error::edit_message)
}
