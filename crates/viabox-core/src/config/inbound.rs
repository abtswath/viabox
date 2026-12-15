use super::*;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TunSettings {
    pub name: Option<String>,
    pub mtu: u16,
    pub addresses: Vec<String>,
    pub route_exclude: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_ipv6: Option<bool>,
    pub auto_route: bool,
    #[cfg(target_os = "linux")]
    pub auto_redirect: bool,
    pub strict_route: bool,
    pub stack: String,
    pub icmp: IcmpPolicy,
}

impl Default for TunSettings {
    fn default() -> Self {
        Self {
            name: None,
            mtu: 1500,
            addresses: vec!["172.19.0.1/30".into()],
            route_exclude: Vec::new(),
            enable_ipv6: None,
            auto_route: true,
            #[cfg(target_os = "linux")]
            auto_redirect: true,
            strict_route: false,
            stack: "gvisor".into(),
            icmp: IcmpPolicy::Rules,
        }
    }
}

impl TunSettings {
    pub fn ipv6_enabled(&self) -> bool {
        self.enable_ipv6
            .unwrap_or_else(|| self.addresses.iter().any(|address| address.contains(':')))
    }

    pub fn interface_addresses(&self) -> Vec<String> {
        let ipv6 = self.ipv6_enabled();
        let mut addresses: Vec<_> = self
            .addresses
            .iter()
            .filter(|address| ipv6 || !address.contains(':'))
            .cloned()
            .collect();
        if ipv6 && !addresses.iter().any(|address| address.contains(':')) {
            addresses.push("fdfe:dcba:9876::1/126".into());
        }
        if addresses.is_empty() && !self.addresses.is_empty() {
            addresses.push("172.19.0.1/30".into());
        }
        addresses
    }

    pub fn route_exclude_addresses(&self) -> Vec<String> {
        let ipv6 = self.enable_ipv6 != Some(false);
        self.route_exclude
            .iter()
            .filter(|address| ipv6 || !address.contains(':'))
            .cloned()
            .collect()
    }
}
