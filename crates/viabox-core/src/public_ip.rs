use std::{net::IpAddr, path::Path, time::Duration};

use serde_json::Value;

use crate::{CoreError, Location, config::MixedEndpoint, sources};

pub const PUBLIC_IP_URLS: &[&str] = &[
    "https://api.ip.sb/geoip",
    "https://api-ipv4.ip.sb/geoip",
    "https://api-ipv6.ip.sb/geoip",
    "https://api.ipapi.is",
    "https://api.internetdata.io/myip",
    "https://api.ip2location.io/",
];

pub const PUBLIC_IP_URL: &str = PUBLIC_IP_URLS[0];

pub fn public_ip_url(value: &str) -> &'static str {
    let value = value.trim();
    PUBLIC_IP_URLS
        .iter()
        .copied()
        .find(|url| *url == value)
        .unwrap_or(PUBLIC_IP_URL)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicIp {
    pub address: IpAddr,
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
}

pub struct PublicIpRequest {
    pub(crate) url: String,
    pub(crate) proxy: MixedEndpoint,
}

impl PublicIpRequest {
    pub async fn fetch(self) -> Result<PublicIp, CoreError> {
        let response = tokio::time::timeout(
            Duration::from_secs(8),
            sources::fetch(
                &Location::Url(self.url),
                Path::new(""),
                &sources::HttpRoute::Proxy(self.proxy),
                &Default::default(),
                16 * 1024,
            ),
        )
        .await
        .map_err(|_| CoreError::Download(crate::DownloadError::Timeout))?
        .map_err(CoreError::Download)?;
        parse(&response.data)
            .map_err(crate::DownloadError::Invalid)
            .map_err(CoreError::Download)
    }
}

fn parse(data: &[u8]) -> Result<PublicIp, String> {
    let body = std::str::from_utf8(data)
        .map_err(|_| "invalid public IP response")?
        .trim();
    if let Ok(address) = body.parse() {
        return Ok(PublicIp {
            address,
            country: Some("unknown".into()),
            region: None,
            city: None,
        });
    }
    let response: Value = serde_json::from_str(body).map_err(|_| "invalid public IP response")?;
    let field = |paths: &[&str]| {
        paths.iter().find_map(|path| {
            response
                .pointer(path)?
                .as_str()
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
    };
    let address = field(&["/ip", "/clientIp", "/ip_addr", "/query"])
        .and_then(|ip| ip.parse().ok())
        .ok_or("invalid public IP response")?;
    let country = field(&[
        "/country_code",
        "/country",
        "/countryCode",
        "/location/country_code",
        "/location/country",
    ])
    .unwrap_or("unknown");
    Ok(PublicIp {
        address,
        country: Some(country.into()),
        region: field(&[
            "/region",
            "/region_name",
            "/location/region",
            "/location/state",
        ])
        .map(str::to_owned),
        city: field(&["/city", "/city_name", "/location/city"]).map(str::to_owned),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_uses_the_first_preset_when_unset() {
        let settings: crate::NetworkSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(settings.public_ip_url, PUBLIC_IP_URLS[0]);
        assert_eq!(public_ip_url("  "), PUBLIC_IP_URLS[0]);
        for url in PUBLIC_IP_URLS {
            assert_eq!(public_ip_url(url), *url);
        }
    }

    #[test]
    fn lookup_fields_follow_provider_precedence() {
        for (body, expected) in [
            (
                r#"{"ip":"192.0.2.1","clientIp":"192.0.2.2","country_code":"JP","country":"Japan"}"#,
                "JP",
            ),
            (
                r#"{"ip":null,"clientIp":"192.0.2.1","country":"Japan","countryCode":"JP"}"#,
                "Japan",
            ),
            (
                r#"{"ip_addr":"192.0.2.1","countryCode":"JP","location":{"country":"Japan"}}"#,
                "JP",
            ),
            (
                r#"{"query":"192.0.2.1","location":{"country_code":"JP","country":"Japan"}}"#,
                "JP",
            ),
            (
                r#"{"ip":"192.0.2.1","location":{"country":"Japan"}}"#,
                "Japan",
            ),
            (r#"{"ip":"192.0.2.1","country":" "}"#, "unknown"),
        ] {
            let lookup = parse(body.as_bytes()).unwrap();
            assert_eq!(lookup.address.to_string(), "192.0.2.1");
            assert_eq!(lookup.country.as_deref(), Some(expected));
        }
        assert!(parse(br#"{"country_code":"JP"}"#).is_err());
    }

    #[test]
    fn parses_lookup_formats_and_optional_location() {
        let lookup =
            parse(br#"{"ip":"192.0.2.8","country":"Example","region":"North","city":" "}"#)
                .unwrap();
        assert_eq!(lookup.address, "192.0.2.8".parse::<IpAddr>().unwrap());
        assert_eq!(lookup.region.as_deref(), Some("North"));
        assert_eq!(lookup.city, None);
        assert_eq!(
            parse(b"2001:db8::1\n").unwrap().address,
            "2001:db8::1".parse::<IpAddr>().unwrap()
        );
        assert!(parse(br#"{"ip":"invalid"}"#).is_err());
    }
}
