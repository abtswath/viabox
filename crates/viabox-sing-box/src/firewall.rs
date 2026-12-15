use std::{io, path::Path};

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
    let Some(scope) = tun_rule_scope(config) else {
        return Ok(());
    };

    let path = dunce::simplified(executable).to_owned();
    tokio::task::spawn_blocking(move || {
        let path = path
            .to_str()
            .ok_or_else(|| io::Error::other("invalid sing-box path"))?;
        register(path, scope).map_err(io::Error::other)
    })
    .await?
}

fn tun_rule_scope(config: &Value) -> Option<&'static str> {
    config["inbounds"]
        .as_array()?
        .iter()
        .any(|inbound| {
            inbound["type"] == "tun"
                && matches!(inbound["stack"].as_str(), Some("system" | "mixed"))
        })
        .then_some("*")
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
        assert_eq!(tun_rule_scope(&json!({})), None);
        let config = json!({"inbounds":[
            {"type":"mixed","listen":"0.0.0.0"},
            {"type":"tun","stack":"gvisor","address":["10.0.0.1/30"]}
        ]});
        assert_eq!(tun_rule_scope(&config), None);
    }

    #[test]
    fn changing_tun_addresses_keeps_all_local_ips_in_scope() {
        for stack in ["system", "mixed"] {
            let mut config = json!({"inbounds":[
                {"type":"tun","stack":stack,"address":"172.19.0.1/30"}
            ]});
            assert_eq!(tun_rule_scope(&config), Some("*"));
            config["inbounds"][0]["address"] = json!(["10.10.74.1/30", "fd00::1/126"]);
            assert_eq!(tun_rule_scope(&config), Some("*"));
        }
    }
}
