use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    io::{self, Write},
    path::Path,
    time::Duration,
};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncReadExt;
use url::Url;
use viabox_subscription::{Diagnostic, Format, ImportedNode};

use crate::{Id, Location, Profile, SubscriptionNode, SubscriptionUsage, config::MixedEndpoint};

pub(crate) const SUBSCRIPTION_LIMIT: usize = 16 * 1024 * 1024;
pub(crate) const RULE_SET_LIMIT: usize = 64 * 1024 * 1024;

pub type RequestHeaders = BTreeMap<String, String>;

pub fn parse_request_headers(text: &str) -> Result<RequestHeaders, usize> {
    let mut headers = RequestHeaders::new();
    for (index, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or(index + 1)?;
        let name = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| index + 1)?;
        let value = value.trim();
        HeaderValue::from_str(value).map_err(|_| index + 1)?;
        if headers.insert(name.to_string(), value.into()).is_some() {
            return Err(index + 1);
        }
    }
    Ok(headers)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DownloadRoute {
    #[default]
    Direct,
    ViaProxy,
}

pub struct RefreshReport {
    pub format: Format,
    pub diagnostics: Vec<Diagnostic>,
    pub active_nodes: usize,
    pub updated_at_ms: i64,
    pub usage: Option<SubscriptionUsage>,
}

pub(crate) struct Download {
    pub data: Vec<u8>,
    pub usage: Option<SubscriptionUsage>,
    pub file_name: Option<String>,
}

impl Location {
    pub fn default_name(&self) -> Option<String> {
        match self {
            Self::File(path) => path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
            Self::Url(url) => http_url(url).ok()?.host_str().map(str::to_owned),
        }
    }
}

fn safe_file_name(value: &str) -> Option<String> {
    let name = value.rsplit(['/', '\\']).next()?.trim();
    (!matches!(name, "" | "." | "..") && !name.chars().any(char::is_control))
        .then(|| name.to_owned())
}

fn attachment_file_name(header: &str) -> Option<String> {
    let mut file_name = None;
    let mut quoted = false;
    let mut escaped = false;
    let parts = header.split(|character| {
        if escaped {
            escaped = false;
            return false;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            ';' if !quoted => return true,
            _ => {}
        }
        false
    });
    for part in parts.skip(1) {
        let Some((key, value)) = part.trim().split_once('=') else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        if key.trim().eq_ignore_ascii_case("filename*") {
            if let Some((charset, rest)) = value.split_once('\'')
                && charset.eq_ignore_ascii_case("UTF-8")
                && let Some((_, encoded)) = rest.split_once('\'')
                && let Ok(decoded) = percent_encoding::percent_decode_str(encoded).decode_utf8()
                && let Some(name) = safe_file_name(&decoded)
            {
                return Some(name);
            }
        } else if key.trim().eq_ignore_ascii_case("filename") {
            file_name = safe_file_name(value);
        }
    }
    file_name
}

pub(crate) fn http_url(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "invalid HTTP(S) URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err("expected an HTTP(S) URL without user information".into());
    }
    Ok(url)
}

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("invalid download URL")]
    Url,
    #[error("invalid request headers")]
    Headers,
    #[error("download exceeded size limit")]
    TooLarge,
    #[error("request timed out")]
    Timeout,
    #[error("HTTP {0}")]
    Status(u16),
    #[error("request failed: {0}")]
    Request(#[source] reqwest::Error),
    #[error("file access failed: {0}")]
    File(#[from] io::Error),
    #[error("invalid response: {0}")]
    Invalid(String),
    #[error(transparent)]
    Subscription(#[from] viabox_subscription::Error),
    #[error("no usable nodes: {0}")]
    NoNodes(String),
    #[error("no data received")]
    Empty,
}

impl From<reqwest::Error> for DownloadError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if let Some(status) = error.status() {
            Self::Status(status.as_u16())
        } else {
            Self::Request(error.without_url())
        }
    }
}

pub(crate) enum HttpRoute {
    Default,
    Direct,
    Proxy(MixedEndpoint),
}

pub(crate) async fn fetch(
    location: &Location,
    work_dir: &Path,
    route: &HttpRoute,
    headers: &RequestHeaders,
    limit: usize,
) -> Result<Download, DownloadError> {
    match location {
        Location::File(path) => {
            let file = tokio::fs::File::open(work_dir.join(path)).await?;
            let mut data = Vec::new();
            file.take(limit as u64 + 1).read_to_end(&mut data).await?;
            if data.len() > limit {
                return Err(DownloadError::TooLarge);
            }
            Ok(Download {
                data,
                usage: None,
                file_name: location.default_name(),
            })
        }
        Location::Url(url) => {
            let url = http_url(url).map_err(|_| DownloadError::Url)?;
            let mut client = reqwest::Client::builder()
                .user_agent(concat!("Viabox/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(45))
                .connect_timeout(Duration::from_secs(10));
            let mut request_headers = HeaderMap::new();
            for (name, value) in headers {
                let name =
                    HeaderName::from_bytes(name.as_bytes()).map_err(|_| DownloadError::Headers)?;
                let mut value = HeaderValue::from_str(value).map_err(|_| DownloadError::Headers)?;
                value.set_sensitive(true);
                request_headers.insert(name, value);
            }
            if request_headers
                .keys()
                .any(|name| !matches!(name.as_str(), "user-agent" | "accept" | "accept-language"))
            {
                let origin = url.origin();
                client = client.redirect(reqwest::redirect::Policy::custom(move |attempt| {
                    if attempt.url().origin() == origin {
                        reqwest::redirect::Policy::limited(10).redirect(attempt)
                    } else {
                        attempt.error("cross-origin redirect with private request headers")
                    }
                }));
            }

            client = match route {
                HttpRoute::Default => client,
                HttpRoute::Direct => client.no_proxy(),
                HttpRoute::Proxy(proxy) => {
                    let mut proxy_route = reqwest::Proxy::all(format!("http://{}", proxy.address))?;

                    if let Some((username, password)) = &proxy.auth {
                        proxy_route = proxy_route.basic_auth(username, password);
                    }

                    client.proxy(proxy_route)
                }
            };

            let mut response = client
                .build()?
                .get(url)
                .headers(request_headers)
                .send()
                .await?;
            if !response.status().is_success() {
                return Err(DownloadError::Status(response.status().as_u16()));
            }
            if response
                .content_length()
                .is_some_and(|length| length > limit as u64)
            {
                return Err(DownloadError::TooLarge);
            }
            let usage = response
                .headers()
                .get("subscription-userinfo")
                .and_then(|value| value.to_str().ok())
                .and_then(parse_usage);
            let file_name = response
                .headers()
                .get(reqwest::header::CONTENT_DISPOSITION)
                .and_then(|value| value.to_str().ok())
                .and_then(attachment_file_name);
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                if data.len() + chunk.len() > limit {
                    return Err(DownloadError::TooLarge);
                }
                data.extend_from_slice(&chunk);
            }
            Ok(Download {
                data,
                usage,
                file_name,
            })
        }
    }
}

pub(crate) struct ParsedDownload {
    subscription: viabox_subscription::Subscription,
    usage: Option<SubscriptionUsage>,
    file_name: Option<String>,
}

pub(crate) fn parse_download(download: Download) -> Result<ParsedDownload, DownloadError> {
    let body = std::str::from_utf8(&download.data)
        .map_err(|_| DownloadError::Invalid("subscription is not UTF-8".into()))?;
    let mut result = viabox_subscription::parse(body)?;
    if result.nodes.is_empty() {
        let message = result
            .diagnostics
            .first()
            .map(|error| error.reason.as_str())
            .unwrap_or("subscription contains no supported nodes");
        return Err(DownloadError::NoNodes(message.into()));
    }
    let mut seen = HashSet::new();
    result
        .nodes
        .retain(|node| seen.insert((node.name.clone(), node.outbound.to_string())));
    Ok(ParsedDownload {
        subscription: result,
        usage: download.usage,
        file_name: download.file_name,
    })
}

pub(crate) fn refresh(
    profile: &mut Profile,
    source_id: Id,
    download: ParsedDownload,
    updated_at_ms: i64,
) -> Result<RefreshReport, DownloadError> {
    let result = download.subscription;
    let source_index = profile
        .subscriptions
        .iter()
        .position(|source| source.id == source_id)
        .ok_or_else(|| DownloadError::Invalid("subscription does not exist".into()))?;
    let largest_id = profile.largest_id();
    let mut old = profile.subscriptions[source_index].nodes.clone();
    let incoming = result.nodes;
    let mut incoming_names = HashMap::new();
    for node in &incoming {
        *incoming_names.entry(node.name.clone()).or_insert(0_usize) += 1;
    }
    let lookup = NodeLookup::new(&old);
    let mut used = HashSet::new();
    let mut updated = Vec::new();
    for incoming in incoming {
        let previous = lookup.match_node(
            &old,
            &incoming,
            incoming_names.get(incoming.name.as_str()).copied() == Some(1),
            &used,
        );
        let mut node = if let Some(index) = previous {
            used.insert(index);
            old[index].clone()
        } else {
            SubscriptionNode {
                id: profile
                    .allocate_after(largest_id)
                    .map_err(DownloadError::Invalid)?,
                original_name: String::new(),
                outbound: Value::Null,
                present: true,
                hidden: false,
                edited: None,
            }
        };
        node.original_name = incoming.name;
        node.outbound = incoming.outbound;
        node.present = true;
        updated.push(node);
    }
    for (index, mut node) in old.drain(..).enumerate() {
        if !used.contains(&index) {
            if result.diagnostics.is_empty() {
                node.present = false;
            }
            updated.push(node);
        }
    }
    if profile.subscriptions[source_index].custom_order {
        let positions: HashMap<_, _> = profile.subscriptions[source_index]
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id, i))
            .collect();
        updated.sort_by_key(|node| positions.get(&node.id).copied().unwrap_or(usize::MAX));
    }
    let active_nodes = updated
        .iter()
        .filter(|node| node.present && !node.hidden)
        .count();
    let source = &mut profile.subscriptions[source_index];
    source.nodes = updated;
    let updated_at_ms = match source.updated_at_ms {
        Some(last) if last == updated_at_ms => last.saturating_add(1),
        _ => updated_at_ms,
    };
    source.updated_at_ms = Some(updated_at_ms);
    source.usage = download.usage;
    source.file_name = download.file_name;
    profile.normalize_selections();
    Ok(RefreshReport {
        format: result.format,
        diagnostics: result.diagnostics,
        active_nodes,
        updated_at_ms,
        usage: download.usage,
    })
}

struct NodeLookup {
    names: HashMap<String, Vec<usize>>,
    fingerprints: HashMap<String, Vec<usize>>,
}

impl NodeLookup {
    fn new(nodes: &[SubscriptionNode]) -> Self {
        let mut lookup = Self {
            names: HashMap::new(),
            fingerprints: HashMap::new(),
        };
        for (index, node) in nodes.iter().enumerate() {
            lookup
                .names
                .entry(node.original_name.clone())
                .or_default()
                .push(index);
            lookup
                .fingerprints
                .entry(fingerprint(&node.outbound))
                .or_default()
                .push(index);
        }
        lookup
    }

    fn match_node(
        &self,
        old: &[SubscriptionNode],
        incoming: &ImportedNode,
        unique_name: bool,
        used: &HashSet<usize>,
    ) -> Option<usize> {
        let same_name = self
            .names
            .get(&incoming.name)
            .map_or(&[][..], Vec::as_slice);
        let same_endpoint = self
            .fingerprints
            .get(&fingerprint(&incoming.outbound))
            .map_or(&[][..], Vec::as_slice);
        same_name
            .iter()
            .copied()
            .find(|index| !used.contains(index) && old[*index].outbound == incoming.outbound)
            .or_else(|| {
                same_endpoint.iter().copied().find(|index| {
                    !used.contains(index) && old[*index].original_name == incoming.name
                })
            })
            .or_else(|| match same_name {
                [index] if unique_name && !used.contains(index) => Some(*index),
                _ => None,
            })
            .or_else(|| match same_endpoint {
                [index] if !used.contains(index) => Some(*index),
                _ => None,
            })
    }
}

fn fingerprint(outbound: &Value) -> String {
    serde_json::json!([
        outbound["type"],
        outbound["server"],
        outbound["server_port"],
        outbound["uuid"],
        outbound["password"],
        outbound["username"]
    ])
    .to_string()
}

fn parse_usage(value: &str) -> Option<SubscriptionUsage> {
    let mut usage = SubscriptionUsage::default();
    let mut matched = false;
    for entry in value.split(';') {
        let Some((key, value)) = entry.trim().split_once('=') else {
            continue;
        };
        let Ok(value) = value.trim().parse::<u64>() else {
            continue;
        };
        match key.trim() {
            "upload" => usage.upload = value,
            "download" => usage.download = value,
            "total" => usage.total = Some(value),
            "expire" => usage.expires_at_seconds = value.try_into().ok().filter(|epoch| *epoch > 0),
            _ => continue,
        }
        matched = true;
    }
    matched.then_some(usage)
}

pub(crate) fn atomic_write(path: &Path, contents: &[u8]) -> io::Result<()> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("path has no parent"))?;
    fs::create_dir_all(directory)?;
    let mut temporary = tempfile::NamedTempFile::new_in(directory)?;
    temporary.write_all(contents)?;
    temporary.as_file().sync_all()?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SubscriptionSource;

    #[test]
    fn uses_the_full_file_name_and_prefers_the_unicode_attachment_name() {
        assert_eq!(
            attachment_file_name(
                "attachment; filename=nodes.txt; filename*=UTF-8''%E8%AE%A2%E9%98%85.yaml"
            )
            .as_deref(),
            Some("订阅.yaml"),
        );
        assert_eq!(
            attachment_file_name(r#"attachment; filename="nodes;backup.yaml""#).as_deref(),
            Some("nodes;backup.yaml")
        );
        assert_eq!(
            Location::Url("https://example.test/path/geo%69p-cn.srs?v=2".into())
                .default_name()
                .as_deref(),
            Some("example.test")
        );
        assert_eq!(
            Location::File("subscriptions/nodes.yaml".into())
                .default_name()
                .as_deref(),
            Some("nodes.yaml")
        );
    }

    #[test]
    fn refresh_preserves_ids_edits_and_hidden_entries() {
        let mut profile = Profile::default();
        profile.subscriptions.push(SubscriptionSource {
            id: 1,
            name: "test".into(),
            location: Location::File("test.txt".into()),
            update_interval_minutes: 60,
            download_route: DownloadRoute::Direct,
            headers: Default::default(),
            updated_at_ms: None,
            usage: None,
            file_name: None,
            custom_order: false,
            nodes: Vec::new(),
        });
        let update = |data: &str| {
            parse_download(Download {
                data: data.as_bytes().to_vec(),
                usage: None,
                file_name: None,
            })
        };
        refresh(
            &mut profile,
            1,
            update("trojan://a@one.test#One\ntrojan://b@two.test#Two").unwrap(),
            0,
        )
        .unwrap();
        let nodes = profile.nodes();
        profile
            .set_subscription_node_hidden(nodes[0].id, true)
            .unwrap();
        let mut edited = nodes[1].clone();
        edited.name = "My node".into();
        profile
            .set_subscription_node_override(edited.id, Some(edited.clone()))
            .unwrap();
        refresh(
            &mut profile,
            1,
            update("trojan://b@two.test#Renamed\ntrojan://c@one.test#One").unwrap(),
            1,
        )
        .unwrap();
        assert_eq!(profile.nodes().len(), 1);
        assert_eq!(profile.nodes()[0].name, "My node");
        assert_eq!(profile.nodes()[0].id, edited.id);
        assert!(update("invalid").is_err());
        assert_eq!(profile.nodes()[0].id, edited.id);
    }
}
