use std::{io, net::IpAddr, path::Path};

use serde_json::Value;
use windows::{
    Win32::{
        Foundation::VARIANT_TRUE,
        NetworkManagement::WindowsFirewall::{
            INetFwPolicy2, INetFwRule, NET_FW_ACTION_ALLOW, NET_FW_IP_PROTOCOL_TCP,
            NET_FW_PROFILE2_ALL, NET_FW_RULE_DIR_IN, NetFwPolicy2, NetFwRule,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
    },
    core::{BSTR, HRESULT, Result},
};

const RULE_NOT_FOUND: HRESULT = HRESULT(0x80070002_u32 as i32);
const DESCRIPTION: &str = "ViaBox TUN TCP";

pub(super) async fn ensure_tun_rule(executable: &Path, config: &Value) -> io::Result<()> {
    let addresses = tun_addresses(config);
    if addresses.is_empty() {
        return Ok(());
    }

    let path = dunce::simplified(executable).to_owned();
    tokio::task::spawn_blocking(move || {
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::other("invalid sing-box path"))?;
        register(path, &addresses).map_err(io::Error::other)
    })
    .await?
}

fn tun_addresses(config: &Value) -> String {
    let mut addresses = Vec::new();
    for inbound in config["inbounds"].as_array().into_iter().flatten() {
        if inbound["type"] != "tun"
            || !matches!(inbound["stack"].as_str(), Some("system" | "mixed"))
        {
            continue;
        }
        let address = &inbound["address"];
        let entries = address
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(address));
        for entry in entries {
            if let Some((ip, _)) = entry.as_str().and_then(|value| value.split_once('/'))
                && let Ok(ip) = ip.parse::<IpAddr>()
                && !ip.is_unspecified()
            {
                addresses.push(ip.to_string());
            }
        }
    }
    addresses.join(",")
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

fn register(path: &str, addresses: &str) -> Result<()> {
    let name = BSTR::from(format!("sing-tun ({path})"));
    let program = BSTR::from(path);
    let description = BSTR::from(DESCRIPTION);
    let local = BSTR::from(addresses);

    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
        let _apartment = Apartment;
        let policy: INetFwPolicy2 = CoCreateInstance(&NetFwPolicy2, None, CLSCTX_INPROC_SERVER)?;
        let rules = policy.Rules()?;
        let rule: INetFwRule = CoCreateInstance(&NetFwRule, None, CLSCTX_INPROC_SERVER)?;
        rule.SetName(&name)?;
        rule.SetDescription(&description)?;
        rule.SetApplicationName(&program)?;
        rule.SetProtocol(NET_FW_IP_PROTOCOL_TCP.0)?;
        rule.SetLocalAddresses(&local)?;
        rule.SetDirection(NET_FW_RULE_DIR_IN)?;
        rule.SetProfiles(NET_FW_PROFILE2_ALL.0)?;
        rule.SetAction(NET_FW_ACTION_ALLOW)?;
        rule.SetEnabled(VARIANT_TRUE)?;
        match rules.Item(&name) {
            Ok(existing) => {
                if existing.Description()? == description
                    && existing.ApplicationName()? == program
                    && existing.LocalAddresses()? != rule.LocalAddresses()?
                {
                    existing.SetLocalAddresses(&local)?;
                }
                Ok(())
            }
            Err(error) if error.code() == RULE_NOT_FOUND => rules.Add(&rule),
            Err(error) => Err(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_system_tcp_listeners_need_firewall_rules() {
        assert!(tun_addresses(&json!({})).is_empty());
        let config = json!({"inbounds":[
            {"type":"mixed","listen":"0.0.0.0"},
            {"type":"tun","stack":"gvisor","address":["10.0.0.1/30"]},
            {"type":"tun","stack":"system","address":["10.10.74.1/30","fd00::1/126"]},
            {"type":"tun","stack":"mixed","address":"172.19.0.1/30"}
        ]});
        assert_eq!(tun_addresses(&config), "10.10.74.1,fd00::1,172.19.0.1");
    }
}
