use crate::i18n::tr;
use chrono::{Datelike, Local, NaiveDate, TimeZone, Timelike};
use gpui_kit::{App, AppContext, Entity, Global};
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::{Arc, LazyLock},
};
use viabox_core::{
    self as core, ConnectionView, GroupMember, Id, Node, NodeTest, Profile, Traffic,
    sing_box::{Log, LogLevel, OutboundList, Status},
    stats::Counters as Totals,
};
pub use viabox_core::{
    Outbound, OutboundMode, Rule, RuleCondition, RuleMode, RuleSet, SubscriptionSource,
};

pub(crate) enum SubscriptionUpdate {
    Updating,
    Failed(crate::error::AppError),
}

#[derive(Default)]
pub struct RuleProgress {
    pub download: RuleSetDownload,
    pub last_download: Option<String>,
}

impl RuleProgress {
    pub fn record_download(&mut self, result: crate::backend::Result<i64>) {
        match result {
            Ok(updated_at_ms) => {
                self.download = RuleSetDownload::Ready;
                self.last_download = rule_set_stamp(updated_at_ms);
            }
            Err(error) => self.download = RuleSetDownload::Failed(error),
        }
    }
}

#[derive(Clone, Default)]
pub enum RuleSetDownload {
    #[default]
    Pending,
    Updating,

    Ready,
    Failed(crate::error::AppError),
}

#[derive(Clone)]
pub struct Connection {
    pub id: Id,
    pub traffic: Traffic,

    pub direct: bool,
    pub outbound_chain: Vec<String>,
    pub ip: String,
    pub port: u16,
    pub network: String,
    pub inbound: String,
    pub process: String,
    pub started: String,
    pub started_tick: u64,
    pub rejected: bool,
    pub upload_rate: u64,
    pub download_rate: u64,
}

impl Connection {
    pub fn node_label(&self) -> &str {
        if self.direct {
            tr("tray.direct")
        } else {
            &self.traffic.node
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Debug,
    Info,
    Warn,
    Error,
}

impl Level {
    pub const ALL: [Self; 4] = [Self::Debug, Self::Info, Self::Warn, Self::Error];

    pub fn name(self) -> &'static str {
        match self {
            Self::Debug => "Debug",
            Self::Info => "Info",
            Self::Warn => "Warn",
            Self::Error => "Error",
        }
    }
}

#[derive(Clone)]
pub struct LogEntry {
    pub id: Id,
    pub time: String,
    pub engine: bool,
    pub level: Level,
    pub text: String,
}

#[derive(Clone, Copy)]
pub struct Sample {
    pub second: u64,
    pub upload: u64,
    pub download: u64,
}

#[derive(Default)]
pub struct RuntimeState {
    pub samples: VecDeque<Sample>,
    pub totals: Totals,
    pub tick: u64,
    pub core_usage: u64,
}
pub struct ConnectionState {
    pub connection_rows: Vec<Connection>,
    pub connections_by_id: HashMap<String, Id>,
    next_connection_id: Id,
}

#[derive(Default)]
pub struct LogState {
    pub logs: VecDeque<LogEntry>,
    pub(crate) file: Option<async_channel::Sender<crate::backend::file_logs::Record>>,
    log_sequence: Id,
    pub level: Level,
}

mod connections;
mod desktop;
mod logs;
mod node_tests;
mod profile;
mod runtime;
pub(crate) use desktop::DesktopPreferences;
pub use node_tests::NodeTestState;
pub use profile::ProfileState;

#[derive(Default)]
pub struct RefreshState {
    pub progress: HashMap<Id, RuleProgress>,
    pub subscription_updates: HashMap<Id, SubscriptionUpdate>,
}

pub fn refresh(cx: &App) -> Entity<RefreshState> {
    cx.global::<Session>().refresh.clone()
}

pub fn tests(cx: &App) -> Entity<NodeTestState> {
    cx.global::<Session>().tests.clone()
}

pub struct Session {
    pub tests: Entity<NodeTestState>,
    pub refresh: Entity<RefreshState>,
    pub profile: Entity<ProfileState>,
    pub runtime: Entity<RuntimeState>,
    pub connections: Entity<ConnectionState>,
    pub logs: Entity<LogState>,
    pub desktop: Entity<DesktopPreferences>,
}

impl Session {
    pub fn new(initial: ProfileState, desktop: DesktopPreferences, cx: &mut App) -> Self {
        let level = initial.settings.log_level.into();

        Self {
            tests: cx.new(|_| NodeTestState::default()),
            refresh: cx.new(|_| {
                let mut state = RefreshState::default();
                for set in &initial.rule_sets {
                    let item = state.progress.entry(set.id).or_default();
                    item.last_download = set.updated_at_ms.and_then(rule_set_stamp);
                    if item.last_download.is_some() {
                        item.download = RuleSetDownload::Ready;
                    }
                }
                state
            }),
            profile: cx.new(|_| initial),
            desktop: cx.new(|_| desktop),
            connections: cx.new(|_| ConnectionState {
                connection_rows: vec![],
                connections_by_id: HashMap::new(),
                next_connection_id: 1,
            }),
            runtime: cx.new(|_| RuntimeState::default()),
            logs: cx.new(|_| LogState {
                level,
                ..Default::default()
            }),
        }
    }
}

impl Global for Session {}

pub(crate) enum EngineStatus {
    Starting,
    Running,
    Stopped,
    Failed(crate::error::AppError),
}

pub fn model(cx: &App) -> Entity<ProfileState> {
    cx.global::<Session>().profile.clone()
}

pub fn runtime(cx: &App) -> Entity<RuntimeState> {
    cx.global::<Session>().runtime.clone()
}

pub fn connections(cx: &App) -> Entity<ConnectionState> {
    cx.global::<Session>().connections.clone()
}

pub fn logs(cx: &App) -> Entity<LogState> {
    cx.global::<Session>().logs.clone()
}

pub fn desktop(cx: &App) -> Entity<DesktopPreferences> {
    cx.global::<Session>().desktop.clone()
}

pub fn change(cx: &mut App, f: impl FnOnce(&mut ProfileState)) {
    let Ok(()) = try_change(cx, |state| {
        f(state);
        Ok::<_, std::convert::Infallible>(())
    });
}

pub fn try_change<T, E>(
    cx: &mut App,
    f: impl FnOnce(&mut ProfileState) -> Result<T, E>,
) -> Result<T, E> {
    let result = model(cx).update(cx, |state, cx| {
        let before = state.profile.clone();
        let result = f(state);
        if result.is_err() {
            state.profile = before;
            return result;
        }
        state.edit += 1;
        state.refresh_nodes();
        cx.notify();
        result
    });
    if result.is_ok() {
        crate::backend::save(cx);
    }
    result
}

pub(crate) fn rule_set_stamp(ms: i64) -> Option<String> {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|time| time.format("%m-%d %H:%M").to_string())
}

pub(crate) fn group_member(tag: &str) -> Option<GroupMember> {
    if let Some(id) = tag.strip_prefix("node-") {
        return id.parse().ok().map(GroupMember::Node);
    }
    tag.strip_prefix("group-")?
        .parse()
        .ok()
        .map(GroupMember::Group)
}

pub fn today() -> i64 {
    i64::from(Local::now().date_naive().num_days_from_ce())
}

pub fn bytes(value: u64) -> String {
    let mut number = value as f64;
    for unit in ["B", "KiB", "MiB", "GiB"] {
        if number < 1024.0 || unit == "GiB" {
            return if unit == "B" {
                format!("{value} B")
            } else {
                format!("{number:.1} {unit}")
            };
        }
        number /= 1024.0;
    }
    unreachable!()
}

#[cfg(test)]
impl ProfileState {
    pub fn fixture() -> Self {
        let mut profile = Profile::with_defaults(&crate::i18n::builtin_names()).unwrap();
        profile.rules.clear();
        profile.groups.clear();
        profile.global_group = Some(22);
        profile.fallback = Outbound::Group(22);
        for id in 101..105 {
            profile.local_nodes.push(Node {
                id,
                name: format!("test {id}"),
                protocol: "Trojan".into(),
                server: "example.org".into(),
                port: 443,
                credential: "test".into(),
                cipher: String::new(),
                flow: String::new(),
                tls: None,
                transport: None,
                source: None,
                delay: None,
            });
        }

        for (id, nodes, groups) in [(21, vec![101, 102, 103], vec![]), (22, vec![104], vec![21])] {
            profile.groups.push(core::Group {
                id,
                name: id.to_string(),
                icon: core::GroupIcon::Auto,
                automatic: false,
                all_sources: false,
                sources: vec![],
                nodes,
                groups,
                name_pattern: None,
                exclude_pattern: None,
                selected: None,
            });
        }
        Self::new(Arc::new(profile), Default::default())
    }
}

pub(crate) fn start_of_day(day: i64) -> i64 {
    let date = i32::try_from(day)
        .ok()
        .and_then(NaiveDate::from_num_days_from_ce_opt);
    date.and_then(|date| date.and_hms_opt(0, 0, 0))
        .and_then(|time| Local.from_local_datetime(&time).earliest())
        .map_or(0, |time| time.timestamp_millis())
}
