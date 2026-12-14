mod engine;
mod profile;
use std::{
    fs::{self, File},
    io,
    net::SocketAddr,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use tokio::{sync::watch, task::JoinHandle, time::timeout};
use viabox_sing_box::{
    ApiClient, ApiError, Engine, EngineError, EngineExit, EngineOptions, StartPermissions,
    wait_exit,
};
use viabox_stats::{Bucket, Counters, Dimension, Gap, MemberBucket, Query, TrafficStore};

use crate::{
    ConfigPreview, GroupMember, Id, Location, OutboundMode, Profile, RefreshReport,
    SubscriptionSource,
    config::MixedEndpoint,
    history::{ConnectionView, Store, now_ms, observe},
    member_tag,
    proxy::ProxyController,
    routing::{GLOBAL_TAG, RULE_SET_MIGRATIONS, RuleSet, RuleSetFormat, migrate_rule_sets},
    sources::{self, DownloadRoute, RULE_SET_LIMIT, SUBSCRIPTION_LIMIT, atomic_write},
};

mod refresh;
pub use crate::proxy::SystemProxyState;
pub use refresh::*;
pub use viabox_sing_box::StartPermissions as EnginePermissions;

#[derive(Debug, thiserror::Error)]
pub enum Recovery {
    #[error("restored")]
    Restored,
    #[error("no previous configuration")]
    None,
    #[error("recovery failed: {0}")]
    Failed(String),
}

#[derive(Debug, thiserror::Error)]
pub enum CoreError {
    #[error("no nodes to test")]
    NoTestNodes,
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error(transparent)]
    Statistics(#[from] viabox_stats::Error),
    #[error("invalid profile: {0}")]
    Profile(String),
    #[error(transparent)]
    Config(#[from] crate::ConfigError),
    #[error("download failed: {0}")]
    Download(#[from] crate::DownloadError),
    #[error("the Viabox engine is stopped")]
    Stopped,
    #[error("the Viabox engine is already running")]
    AlreadyRunning,
    #[error("automatic strategy groups choose their own member")]
    AutomaticStrategyGroup,
    #[error("apply the strategy configuration before manually selecting a member")]
    StrategyConfigNotApplied,
    #[error("profile application failed: {application}. Previous configuration: {recovery}")]
    Apply {
        #[source]
        application: Box<CoreError>,
        recovery: Recovery,
    },
}

#[derive(Clone)]
pub struct CoreOptions {
    pub data_dir: PathBuf,
    pub sing_box: PathBuf,
}

#[derive(Clone, Debug)]
pub struct EngineInfo {
    pub version: String,
    pub api_version: i32,
    pub api_address: SocketAddr,
    pub started_at_ms: i64,
    pub epoch: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeApiLimitation {
    ProcessLifecycle,
    ConfigurationReload,
    TunToggle,
    SystemProxy,
    SubscriptionRefresh,
    RuleSetRefresh,
    HistoricalTraffic,
    StableRuleId,
    RejectedConnectionEvents,
    PerRequestLatencyUrl,
}

pub const NATIVE_API_LIMITATIONS: &[NativeApiLimitation] = &[
    NativeApiLimitation::ProcessLifecycle,
    NativeApiLimitation::ConfigurationReload,
    NativeApiLimitation::TunToggle,
    NativeApiLimitation::SystemProxy,
    NativeApiLimitation::SubscriptionRefresh,
    NativeApiLimitation::RuleSetRefresh,
    NativeApiLimitation::HistoricalTraffic,
    NativeApiLimitation::StableRuleId,
    NativeApiLimitation::RejectedConnectionEvents,
    NativeApiLimitation::PerRequestLatencyUrl,
];

pub struct RuleSetRefresh {
    pub path: PathBuf,
    pub updated_at_ms: i64,
}

#[cfg(windows)]
#[derive(Clone)]
pub struct SessionEnd(std::sync::Weak<Mutex<ProxyController>>);

#[cfg(windows)]
impl SessionEnd {
    pub fn restore_proxy(&self) -> io::Result<()> {
        if let Some(proxy) = self.0.upgrade() {
            proxy
                .lock()
                .map_err(|error| io::Error::other(error.to_string()))?
                .end_session()?;
        }
        Ok(())
    }
}

pub struct Core {
    data_dir: PathBuf,
    rule_sets_dir: PathBuf,
    profile: Arc<Profile>,
    revision: u64,
    applied_revision: u64,
    pending_changes: bool,
    config_revision: u64,
    engine: EngineOptions,
    running: Option<Running>,
    statistics: Store,
    proxy: Arc<Mutex<ProxyController>>,
    _state_lock: File,
}

struct Running {
    engine: Engine,
    profile: Profile,
    config: ConfigPreview,
    permissions: StartPermissions,
    connections: watch::Receiver<ConnectionView>,
    observer: JoinHandle<()>,
}

impl Core {
    pub fn open(options: CoreOptions) -> Result<Self, CoreError> {
        Self::open_profile(options, None)
    }

    pub fn open_with_defaults(
        options: CoreOptions,
        names: &crate::BuiltinNames,
    ) -> Result<Self, CoreError> {
        Self::open_profile(options, Some(names))
    }

    fn open_profile(
        options: CoreOptions,
        names: Option<&crate::BuiltinNames>,
    ) -> Result<Self, CoreError> {
        fs::create_dir_all(&options.data_dir)?;
        let data_dir = fs::canonicalize(&options.data_dir)?;
        let state_lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_dir.join("core.lock"))?;
        state_lock.try_lock().map_err(io::Error::other)?;

        let profile_path = data_dir.join("profile.json");
        let rule_sets_dir = data_dir.join("rule-sets");
        let bundled = options.sing_box.with_file_name("rule-sets");

        let (mut profile, existing, mut changed) = match fs::read(&profile_path) {
            Ok(contents) => {
                let mut profile: Profile = serde_json::from_slice(&contents)?;
                profile.validate_ids().map_err(CoreError::Profile)?;

                let existing = profile.rule_sets.len();
                let migrated = migrate_rule_sets(&mut profile, RULE_SET_MIGRATIONS)
                    .map_err(CoreError::Profile)?;

                (profile, existing, migrated)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => match names {
                Some(names) => (
                    Profile::with_defaults(names).map_err(CoreError::Profile)?,
                    0,
                    true,
                ),
                None => (Profile::default(), 0, false),
            },
            Err(error) => return Err(error.into()),
        };

        changed |= profile.install_rule_sets(&bundled, &rule_sets_dir, existing)?;
        changed |= profile.initialize_rule_set_times(&rule_sets_dir);

        if changed {
            atomic_write(&profile_path, &serde_json::to_vec_pretty(&profile)?)?;
        }

        let work_dir = data_dir.join("engine");
        fs::create_dir_all(&work_dir)?;

        let engine = EngineOptions {
            executable: options.sing_box,
            work_dir,
            api_port: 0,
            api_secret: None,
        };
        let statistics = Arc::new(Mutex::new(TrafficStore::open(
            data_dir.join("traffic.sqlite3"),
        )?));
        let proxy = Arc::new(Mutex::new(ProxyController::new(
            data_dir.join("proxy-recovery.json"),
        )));
        Ok(Self {
            data_dir,
            rule_sets_dir,
            profile: Arc::new(profile),
            revision: 0,
            applied_revision: 0,
            pending_changes: false,
            config_revision: 0,
            engine,
            running: None,
            statistics,
            proxy,
            _state_lock: state_lock,
        })
    }

    pub fn engine_executable(&self) -> &std::path::Path {
        &self.engine.executable
    }

    fn engine_options(&self, profile: &Profile) -> EngineOptions {
        let mut engine = self.engine.clone();
        engine.api_port = profile.settings.api_port;
        engine.api_secret = profile.settings.api_secret.clone();
        engine
    }

    pub async fn check(&self, profile: &Profile) -> Result<ConfigPreview, CoreError> {
        let preview = self.preview(profile)?;
        self.engine_options(profile).check(&preview.config).await?;
        Ok(preview)
    }

    pub fn engine_info(&self) -> Option<EngineInfo> {
        let engine = &self.live()?.engine;
        Some(EngineInfo {
            version: engine.version().version.clone(),
            api_version: engine.version().api_version,
            api_address: engine.address(),
            started_at_ms: engine.started_at_ms(),
            epoch: engine.epoch().into(),
        })
    }

    pub fn api(&self) -> Result<ApiClient, CoreError> {
        Ok(self.live().ok_or(CoreError::Stopped)?.engine.api().clone())
    }

    pub fn start_node_tests(
        &self,
        ids: Vec<Id>,
        test: crate::NodeTest,
    ) -> Result<JoinHandle<Result<crate::NodeTestResults, CoreError>>, CoreError> {
        crate::speed_test::start(self.engine.clone(), &self.profile, ids, test)
    }

    pub fn public_ip_request(&self, url: &str) -> Result<crate::PublicIpRequest, CoreError> {
        let url = sources::http_url(url).map_err(CoreError::Profile)?;
        Ok(crate::PublicIpRequest {
            url: url.into(),
            proxy: self.engine_inbound()?,
        })
    }

    pub fn connection_view(&self) -> Result<watch::Receiver<ConnectionView>, CoreError> {
        Ok(self.live().ok_or(CoreError::Stopped)?.connections.clone())
    }

    pub fn engine_exit(&self) -> Option<watch::Receiver<Option<EngineExit>>> {
        self.running
            .as_ref()
            .map(|running| running.engine.exit_events())
    }

    pub fn due_subscriptions(&self, at_ms: i64) -> Vec<Id> {
        self.profile
            .subscriptions
            .iter()
            .filter(|source| {
                let interval_ms = i64::from(source.update_interval_minutes) * 60_000;
                interval_ms > 0
                    && source
                        .updated_at_ms
                        .is_none_or(|updated| at_ms.saturating_sub(updated) >= interval_ms)
            })
            .map(|source| source.id)
            .collect()
    }

    pub fn has_missing_rule_sets(&self) -> bool {
        self.profile.rule_sets.iter().any(|set| {
            matches!(set.location, Location::Url(_)) && !set.has_file(&self.rule_sets_dir)
        })
    }

    pub fn due_rule_sets(&self, at_ms: i64) -> Vec<Id> {
        self.profile
            .rule_sets
            .iter()
            .filter(|set| {
                if !matches!(set.location, Location::Url(_)) {
                    return false;
                }

                // A missing file needs an initial download even when periodic refresh is off.
                let interval_ms = i64::from(set.update_interval_minutes) * 60_000;
                !set.has_file(&self.rule_sets_dir)
                    || (interval_ms > 0
                        && set
                            .updated_at_ms
                            .is_none_or(|updated| at_ms.saturating_sub(updated) >= interval_ms))
            })
            .map(|set| set.id)
            .collect()
    }

    pub fn system_proxy_state(&self) -> Result<SystemProxyState, CoreError> {
        let epoch = self.live().map(|running| running.engine.epoch());
        Ok(self.lock_proxy()?.state(epoch)?)
    }

    pub fn system_proxy_bypass(&self) -> Result<String, CoreError> {
        Ok(self.lock_proxy()?.bypass()?)
    }

    pub fn set_system_proxy_bypass(&self, bypass: &str) -> Result<String, CoreError> {
        Ok(self.lock_proxy()?.set_bypass(bypass)?)
    }

    pub async fn set_system_proxy(&self, enabled: bool) -> Result<SystemProxyState, CoreError> {
        if !cfg!(any(windows, target_os = "linux")) {
            return Err(
                io::Error::new(io::ErrorKind::Unsupported, "unsupported system proxy").into(),
            );
        }
        if !enabled {
            return self.recover_system_proxy();
        }
        let running = self.live().ok_or(CoreError::Stopped)?;
        let endpoint = running.config.mixed_endpoint().ok_or_else(|| {
            CoreError::Profile("the running configuration has no local mixed inbound".into())
        })?;
        if endpoint.auth.is_some() {
            return Err(CoreError::Profile(
                "system proxy needs an unauthenticated mixed inbound".into(),
            ));
        }
        timeout(
            Duration::from_secs(2),
            tokio::net::TcpStream::connect(endpoint.address),
        )
        .await
        .map_err(io::Error::other)??;
        let proxy = self.lock_proxy()?;
        if !running.engine.is_running() {
            return Err(CoreError::Stopped);
        }
        proxy.enable(running.engine.epoch(), endpoint.address)?;
        Ok(SystemProxyState::Managed)
    }

    #[cfg(windows)]
    pub fn session_end(&self) -> SessionEnd {
        SessionEnd(Arc::downgrade(&self.proxy))
    }

    pub fn recover_system_proxy(&self) -> Result<SystemProxyState, CoreError> {
        Ok(self.lock_proxy()?.restore(None)?)
    }

    pub fn traffic_totals(&self, query: &Query) -> Result<Counters, CoreError> {
        Ok(self.lock_statistics()?.totals(query)?)
    }

    pub fn traffic(&self, query: &Query, dimension: Dimension) -> Result<Vec<Bucket>, CoreError> {
        Ok(self.lock_statistics()?.query(query, dimension)?)
    }

    pub fn traffic_gaps(&self) -> Result<Vec<Gap>, CoreError> {
        Ok(self.lock_statistics()?.gaps()?)
    }

    pub fn member_traffic(
        &self,
        group: Option<Id>,
        today_ms: i64,
    ) -> JoinHandle<Result<Vec<MemberBucket>, CoreError>> {
        let path = self.data_dir.join("traffic.sqlite3");
        let tag = group.map(|id| member_tag(GroupMember::Group(id)));
        tokio::task::spawn_blocking(move || {
            Ok(TrafficStore::member_traffic(
                path,
                tag.as_deref(),
                today_ms,
            )?)
        })
    }

    pub fn traffic_report(
        &self,
        from_ms: i64,
        until_ms: i64,
    ) -> JoinHandle<Result<viabox_stats::TrafficReport, CoreError>> {
        let path = self.data_dir.join("traffic.sqlite3");
        tokio::task::spawn_blocking(move || {
            Ok(viabox_stats::TrafficReport::open(path, from_ms, until_ms)?)
        })
    }

    pub fn traffic_records(
        &self,
        from_ms: i64,
        until_ms: i64,
    ) -> Result<Vec<viabox_stats::TrafficRecord>, CoreError> {
        Ok(self.lock_statistics()?.records(from_ms, until_ms)?)
    }

    fn persist_profile(&self, profile: &Profile) -> Result<(), CoreError> {
        atomic_write(
            &self.data_dir.join("profile.json"),
            &serde_json::to_vec_pretty(profile)?,
        )?;
        Ok(())
    }

    fn subscription_route(
        &self,
        location: &Location,
        route: DownloadRoute,
    ) -> Result<sources::HttpRoute, CoreError> {
        if route == DownloadRoute::Direct || matches!(location, Location::File(_)) {
            return Ok(sources::HttpRoute::Direct);
        }

        self.engine_inbound().map(sources::HttpRoute::Proxy)
    }

    fn engine_inbound(&self) -> Result<MixedEndpoint, CoreError> {
        self.live()
            .ok_or(CoreError::Stopped)?
            .config
            .mixed_endpoint()
            .ok_or_else(|| {
                CoreError::Profile("the running configuration has no local mixed inbound".into())
            })
    }

    fn lock_proxy(&self) -> Result<MutexGuard<'_, ProxyController>, CoreError> {
        self.proxy
            .lock()
            .map_err(|error| io::Error::other(error.to_string()).into())
    }

    fn lock_statistics(&self) -> Result<MutexGuard<'_, TrafficStore>, CoreError> {
        self.statistics
            .lock()
            .map_err(|error| io::Error::other(error.to_string()).into())
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        if let Some(running) = self.running.as_ref()
            && let Ok(proxy) = self.proxy.lock()
        {
            let _ = proxy.restore(Some(running.engine.epoch()));
        }
    }
}
