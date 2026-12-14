use crate::DownloadError;
use std::{
    io,
    net::{Ipv4Addr, TcpListener},
    time::Duration,
};

use reqwest::{Client, Proxy, Url};
use tokio::{
    task::{JoinHandle, JoinSet},
    time::{Instant, sleep, timeout_at},
};
use viabox_sing_box::{EngineOptions, StartPermissions};

use crate::{CoreError, GroupMember, Id, Profile, config::speed_test_config, member_tag, sources};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum NodeTest {
    Latency,
    Download,
}

pub type NodeTestResults = Vec<(Id, Result<u64, DownloadError>)>;

pub(crate) fn start(
    engine: EngineOptions,
    profile: &Profile,
    ids: Vec<Id>,
    test: NodeTest,
) -> Result<JoinHandle<Result<NodeTestResults, CoreError>>, CoreError> {
    let configured_url = match test {
        NodeTest::Latency => &profile.settings.test_url,
        NodeTest::Download => &profile.settings.download_test_url,
    };
    let url = sources::http_url(configured_url).map_err(CoreError::Profile)?;
    let nodes = profile.nodes();
    let targets: Vec<_> = ids
        .into_iter()
        .filter(|id| nodes.iter().any(|node| node.id == *id))
        .map(|id| (id, member_tag(GroupMember::Node(id))))
        .collect();
    if targets.is_empty() {
        return Err(CoreError::NoTestNodes);
    }
    let address = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?;
    let password = uuid::Uuid::new_v4().simple().to_string();
    let tags: Vec<_> = targets.iter().map(|(_, tag)| tag.clone()).collect();
    let config =
        speed_test_config(profile, &tags, address.port(), &password).map_err(CoreError::Profile)?;
    let proxy = Proxy::all(format!("http://{address}")).map_err(http_error)?;

    Ok(tokio::spawn(async move {
        let mut engine = engine.start(&config, StartPermissions::default()).await?;
        let mut results = Vec::new();
        let concurrency = match test {
            NodeTest::Latency => 8,
            NodeTest::Download => 1,
        };
        for batch in targets.chunks(concurrency) {
            let mut pending = JoinSet::new();
            for (id, tag) in batch {
                let id = *id;
                let proxy = proxy.clone().basic_auth(tag, &password);
                let url = url.clone();
                pending.spawn(async move { (id, measure(proxy, &url, test).await) });
            }
            while let Some(result) = pending.join_next().await {
                results.push(result.map_err(io::Error::other)?);
            }
        }
        engine.stop().await?;
        Ok(results)
    }))
}

fn http_error(error: reqwest::Error) -> CoreError {
    CoreError::Download(error.into())
}

async fn measure(proxy: Proxy, url: &Url, test: NodeTest) -> Result<u64, DownloadError> {
    let client = Client::builder().no_proxy().proxy(proxy).build()?;
    if matches!(test, NodeTest::Latency) {
        let deadline = Instant::now() + Duration::from_secs(10);
        let first = latency_sample(&client, url, deadline).await;
        let interval = Duration::from_millis(100);
        if Instant::now() + interval >= deadline {
            return first;
        }

        sleep(interval).await;
        let second = latency_sample(&client, url, deadline).await;
        return match (first, second) {
            (Ok(a), Ok(b)) => Ok(a.min(b)),
            (Ok(ms), Err(_)) => Ok(ms),
            (Err(_), result) => result,
        };
    }

    let deadline = Instant::now() + Duration::from_secs(20);
    let mut response = timeout_at(deadline, client.get(url.clone()).send())
        .await
        .map_err(|_| DownloadError::Timeout)?
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| DownloadError::from(error))?;

    let started_download = Instant::now();
    let mut bytes = 0;
    while bytes < 100_000_000 {
        match timeout_at(deadline, response.chunk()).await {
            Ok(Ok(Some(chunk))) => bytes += chunk.len(),
            Ok(Ok(None)) | Err(_) => break,
            Ok(Err(error)) => return Err(DownloadError::from(error)),
        }
    }
    if bytes == 0 {
        return Err(DownloadError::Empty);
    }
    Ok((bytes as f64 / started_download.elapsed().as_secs_f64().max(0.001)) as u64)
}

async fn latency_sample(
    client: &Client,
    url: &Url,
    deadline: Instant,
) -> Result<u64, DownloadError> {
    let start = Instant::now();
    timeout_at(deadline, async {
        let mut response = client.get(url.clone()).send().await?.error_for_status()?;
        while response.chunk().await?.is_some() {}
        Ok(start.elapsed().as_millis().max(1) as u64)
    })
    .await
    .map_err(|_| DownloadError::Timeout)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        time::timeout,
    };

    async fn test_latency(responses: [(u16, u64); 2]) -> Result<u64, DownloadError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let proxy = Proxy::all(format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let url = Url::parse("http://test.invalid/latency").unwrap();
        let server = async {
            let (stream, _) = listener.accept().await.unwrap();
            let (reader, mut writer) = stream.into_split();
            let mut lines = BufReader::new(reader).lines();
            let mut last_response = None;
            for (status, delay_ms) in responses {
                let request = lines.next_line().await.unwrap().unwrap();
                assert!(request.starts_with("GET "));
                if let Some(sent) = last_response {
                    assert!(Instant::now() - sent >= Duration::from_millis(100));
                }
                while !lines.next_line().await.unwrap().unwrap().is_empty() {}

                sleep(Duration::from_millis(delay_ms)).await;
                let response = format!("HTTP/1.1 {status} Test\r\nContent-Length: 2\r\n\r\nok");
                last_response = Some(Instant::now());
                writer.write_all(response.as_bytes()).await.unwrap();
            }
        };
        timeout(Duration::from_secs(3), async {
            let (_, result) = tokio::join!(server, measure(proxy, &url, NodeTest::Latency));
            result
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn latency_reuses_connection_and_keeps_faster_sample() {
        for responses in [[(200, 200), (200, 0)], [(200, 0), (200, 200)]] {
            let ms = test_latency(responses).await.unwrap();
            assert!((1..200).contains(&ms));
        }
    }

    #[tokio::test]
    async fn latency_requires_at_least_one_successful_request() {
        assert!(test_latency([(503, 0), (200, 0)]).await.is_ok());
        assert!(test_latency([(200, 0), (503, 0)]).await.is_ok());
        assert!(matches!(
            test_latency([(503, 0), (503, 0)]).await,
            Err(DownloadError::Status(503))
        ));
    }
}
