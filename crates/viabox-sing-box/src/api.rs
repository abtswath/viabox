use std::{net::SocketAddr, time::Duration};

use tonic::{
    Request, Status as RpcStatus, Streaming,
    metadata::MetadataValue,
    service::interceptor::InterceptedService,
    transport::{Channel, Endpoint},
};

mod wire {
    tonic::include_proto!("daemon");
}

pub use tonic::{Code as ApiCode, Status as ApiError, Streaming as ApiStream};

pub use wire::{
    ClashModeStatus as ModeStatus, Connection, ConnectionEvent, ConnectionEventType,
    ConnectionEvents, DefaultLogLevel, Group, GroupItem, Groups, Log, LogLevel,
    NetworkQualityTestProgress, NetworkQualityTestRequest, OutboundList, ProcessInfo,
    ServiceStatus, Status, Version, log::Message as LogMessage,
    service_status::Type as ServiceState,
};

use wire::started_service_client::StartedServiceClient;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct Authorization(Option<MetadataValue<tonic::metadata::Ascii>>);

impl tonic::service::Interceptor for Authorization {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, RpcStatus> {
        if let Some(secret) = &self.0 {
            request
                .metadata_mut()
                .insert("authorization", secret.clone());
        }
        Ok(request)
    }
}

#[derive(Clone)]
pub struct ApiClient {
    inner: StartedServiceClient<InterceptedService<Channel, Authorization>>,
}

impl ApiClient {
    pub fn new(address: SocketAddr, secret: &str) -> Result<Self, RpcStatus> {
        if !address.ip().is_loopback() || address.port() == 0 {
            return Err(RpcStatus::invalid_argument(
                "API address must be on loopback",
            ));
        }
        let mut authorization = None;
        if !secret.is_empty() {
            let mut value = MetadataValue::try_from(format!("Bearer {secret}"))
                .map_err(|_| RpcStatus::invalid_argument("invalid API secret"))?;
            value.set_sensitive(true);
            authorization = Some(value);
        }
        let channel = Endpoint::from_shared(format!("http://{address}"))
            .map_err(|error| RpcStatus::invalid_argument(error.to_string()))?
            .connect_timeout(REQUEST_TIMEOUT)
            .connect_lazy();
        Ok(Self {
            inner: StartedServiceClient::with_interceptor(channel, Authorization(authorization)),
        })
    }

    pub async fn version(&self) -> Result<Version, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .get_version(unary(()))
            .await?
            .into_inner())
    }

    pub async fn started_at(&self) -> Result<i64, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .get_started_at(unary(()))
            .await?
            .into_inner()
            .started_at)
    }

    pub async fn service_status(&self) -> Result<Streaming<ServiceStatus>, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .subscribe_service_status(())
            .await?
            .into_inner())
    }

    pub async fn status(&self, interval: Duration) -> Result<Streaming<Status>, RpcStatus> {
        let request = wire::SubscribeStatusRequest {
            interval: interval_nanos(interval)?,
        };
        Ok(self
            .inner
            .clone()
            .subscribe_status(request)
            .await?
            .into_inner())
    }

    pub async fn groups(&self) -> Result<Streaming<Groups>, RpcStatus> {
        Ok(self.inner.clone().subscribe_groups(()).await?.into_inner())
    }

    pub async fn outbounds(&self) -> Result<Streaming<OutboundList>, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .subscribe_outbounds(())
            .await?
            .into_inner())
    }

    pub async fn logs(&self) -> Result<Streaming<Log>, RpcStatus> {
        Ok(self.inner.clone().subscribe_log(()).await?.into_inner())
    }

    pub async fn default_log_level(&self) -> Result<DefaultLogLevel, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .get_default_log_level(unary(()))
            .await?
            .into_inner())
    }

    pub async fn clear_logs(&self) -> Result<(), RpcStatus> {
        self.inner.clone().clear_logs(unary(())).await?;
        Ok(())
    }

    pub async fn mode(&self) -> Result<ModeStatus, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .get_clash_mode_status(unary(()))
            .await?
            .into_inner())
    }

    pub async fn set_mode(&self, mode: &str) -> Result<(), RpcStatus> {
        let current = self.mode().await?;
        let mode = current
            .mode_list
            .into_iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(mode))
            .ok_or_else(|| {
                RpcStatus::invalid_argument("mode unavailable in the running configuration")
            })?;
        self.inner
            .clone()
            .set_clash_mode(unary(wire::ClashMode { mode }))
            .await?;
        Ok(())
    }

    pub async fn select(&self, group: &str, outbound: &str) -> Result<(), RpcStatus> {
        let request = wire::SelectOutboundRequest {
            group_tag: group.into(),
            outbound_tag: outbound.into(),
        };
        self.inner.clone().select_outbound(unary(request)).await?;
        Ok(())
    }

    pub async fn url_test(&self, outbound: &str) -> Result<(), RpcStatus> {
        let request = wire::UrlTestRequest {
            outbound_tag: outbound.into(),
        };
        self.inner.clone().url_test(unary(request)).await?;
        Ok(())
    }

    pub async fn network_quality(
        &self,
        request: NetworkQualityTestRequest,
    ) -> Result<Streaming<NetworkQualityTestProgress>, RpcStatus> {
        Ok(self
            .inner
            .clone()
            .start_network_quality_test(request)
            .await?
            .into_inner())
    }

    pub async fn connections(
        &self,
        interval: Duration,
    ) -> Result<Streaming<ConnectionEvents>, RpcStatus> {
        let request = wire::SubscribeConnectionsRequest {
            interval: interval_nanos(interval)?,
        };
        Ok(self
            .inner
            .clone()
            .subscribe_connections(request)
            .await?
            .into_inner())
    }

    pub async fn close_connection(&self, id: &str) -> Result<(), RpcStatus> {
        uuid::Uuid::parse_str(id)
            .map_err(|_| RpcStatus::invalid_argument("invalid connection ID"))?;
        let request = wire::CloseConnectionRequest { id: id.into() };
        self.inner.clone().close_connection(unary(request)).await?;
        Ok(())
    }

    pub async fn close_all_connections(&self) -> Result<(), RpcStatus> {
        self.inner.clone().close_all_connections(unary(())).await?;
        Ok(())
    }
}

fn unary<T>(value: T) -> Request<T> {
    let mut request = Request::new(value);
    request.set_timeout(REQUEST_TIMEOUT);
    request
}

fn interval_nanos(interval: Duration) -> Result<i64, RpcStatus> {
    interval
        .as_nanos()
        .try_into()
        .map_err(|_| RpcStatus::invalid_argument("subscription interval is too large"))
}
