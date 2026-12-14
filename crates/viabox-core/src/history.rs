use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use tokio::{
    sync::watch,
    time::{sleep, timeout},
};
use viabox_sing_box::{
    ApiClient, Connection, ConnectionEventType, ConnectionEvents, EngineExit, wait_exit,
};
use viabox_stats::{ConnectionLabels, Counters, Gap, Observation, TrafficStore};

#[derive(Clone)]
pub struct Traffic {
    pub day: i64,
    pub hour: u8,
    pub domain: String,
    pub host: String,
    pub destination: String,
    pub node: String,
    pub rule: String,
    pub group: String,
    pub route: Vec<crate::GroupMember>,
    pub upload: u64,
    pub download: u64,
}

const INTERVAL: Duration = Duration::from_secs(1);

pub(crate) type Store = Arc<Mutex<TrafficStore>>;

#[derive(Clone)]
pub struct LiveConnection {
    pub connection: Connection,
    pub latest: Counters,
}

#[derive(Clone, Default)]
pub struct ConnectionView {
    pub online: bool,
    pub active: BTreeMap<String, LiveConnection>,
    pub updated_at_ms: Option<i64>,
    pub error: Option<String>,
}

pub(crate) async fn observe(
    api: ApiClient,
    epoch: String,
    groups: HashSet<String>,
    store: Store,
    updates: watch::Sender<ConnectionView>,
    mut exit: watch::Receiver<Option<EngineExit>>,
) {
    let mut view = ConnectionView::default();
    let mut gap_start = None;
    let mut retry = INTERVAL;
    loop {
        let stream = tokio::select! {
            result = timeout(Duration::from_secs(8), api.connections(INTERVAL)) => result,
            _ = wait_exit(&mut exit) => break,
        };
        let disconnected = match stream {
            Ok(Ok(mut stream)) => {
                let mut first = true;
                loop {
                    let frame = tokio::select! {
                        result = stream.message() => result,
                        _ = wait_exit(&mut exit) => break Ok(()),
                    };
                    let frame = match frame {
                        Ok(Some(frame)) => frame,
                        Ok(None) => break Err("connection stream ended".to_owned()),
                        Err(error) => break Err(error.to_string()),
                    };
                    if first && !frame.reset {
                        break Err("connection stream did not start with a snapshot".into());
                    }
                    first = false;
                    let now = now_ms();
                    let observations = observations(&frame, &groups);
                    if let Err(error) =
                        persist(store.clone(), epoch.clone(), now, observations).await
                    {
                        break Err(error);
                    }
                    if let Some(from_ms) = gap_start.take() {
                        record_gap(
                            store.clone(),
                            Gap {
                                epoch: epoch.clone(),
                                from_ms,
                                until_ms: now,
                            },
                        )
                        .await;
                    }
                    retry = INTERVAL;
                    update_view(&mut view, frame, now);
                    updates.send_replace(view.clone());
                }
            }
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("connection stream did not open before its deadline".into()),
        };
        if disconnected.is_ok() || exit.borrow().is_some() {
            if gap_start.is_none() && !view.active.is_empty() {
                gap_start = view.updated_at_ms;
            }
            break;
        }

        gap_start.get_or_insert_with(now_ms);
        view.online = false;
        view.error = disconnected.err();
        updates.send_replace(view.clone());
        tokio::select! {
            _ = sleep(retry) => {
                retry = (retry * 2).min(Duration::from_secs(30));
            }
            _ = wait_exit(&mut exit) => break,
        }
    }
    if let Some(from_ms) = gap_start {
        record_gap(
            store,
            Gap {
                epoch,
                from_ms,
                until_ms: now_ms(),
            },
        )
        .await;
    }
    view.online = false;
    view.active.clear();
    updates.send_replace(view);
}

fn observations(frame: &ConnectionEvents, groups: &HashSet<String>) -> Vec<Observation> {
    let mut output = Vec::new();
    for event in &frame.events {
        match event.r#type() {
            ConnectionEventType::ConnectionEventNew
            | ConnectionEventType::ConnectionEventClosed => {
                if let Some(connection) = &event.connection {
                    output.push(Observation::Snapshot {
                        id: event.id.clone(),
                        labels: ConnectionLabels {
                            process: connection
                                .process_info
                                .as_ref()
                                .and_then(|info| present(&info.process_path)),
                            domain: present(&connection.domain),
                            destination: connection.destination.clone(),
                            rule: present(&connection.rule),
                            outbound: connection.outbound.clone(),
                            chain: connection.chain_list.clone(),
                            groups: connection
                                .chain_list
                                .iter()
                                .filter(|tag| groups.contains(*tag))
                                .cloned()
                                .collect(),
                        },
                        total: counters(connection.uplink_total, connection.downlink_total),
                    });
                }
            }
            ConnectionEventType::ConnectionEventUpdate => {
                let delta = counters(event.uplink_delta, event.downlink_delta);
                if delta != Counters::default() {
                    output.push(Observation::Delta {
                        id: event.id.clone(),
                        delta,
                    });
                }
            }
        }
    }
    output
}

fn update_view(view: &mut ConnectionView, frame: ConnectionEvents, now: i64) {
    if frame.reset {
        view.active.clear();
    }
    view.online = true;
    view.updated_at_ms = Some(now);
    view.error = None;
    for event in frame.events {
        match event.r#type() {
            ConnectionEventType::ConnectionEventNew => {
                if let Some(connection) = event.connection
                    && connection.closed_at == 0
                {
                    view.active.insert(
                        event.id,
                        LiveConnection {
                            connection,
                            latest: Counters::default(),
                        },
                    );
                }
            }
            ConnectionEventType::ConnectionEventUpdate => {
                if let Some(entry) = view.active.get_mut(&event.id) {
                    entry.latest = counters(event.uplink_delta, event.downlink_delta);
                    entry.connection.uplink = event.uplink_delta.max(0);
                    entry.connection.downlink = event.downlink_delta.max(0);
                    entry.connection.uplink_total = entry
                        .connection
                        .uplink_total
                        .saturating_add(entry.connection.uplink);
                    entry.connection.downlink_total = entry
                        .connection
                        .downlink_total
                        .saturating_add(entry.connection.downlink);
                }
            }
            ConnectionEventType::ConnectionEventClosed => {
                view.active.remove(&event.id);
            }
        }
    }
}

fn counters(upload: i64, download: i64) -> Counters {
    Counters {
        upload: upload.max(0) as u64,
        download: download.max(0) as u64,
    }
}

fn present(value: &str) -> Option<String> {
    (!value.is_empty()).then(|| value.to_owned())
}

async fn persist(
    store: Store,
    epoch: String,
    now: i64,
    observations: Vec<Observation>,
) -> Result<(), String> {
    if observations.is_empty() {
        return Ok(());
    }
    tokio::task::spawn_blocking(move || {
        store
            .lock()
            .map_err(|error| error.to_string())?
            .apply(&epoch, now, &observations)
            .map_err(|error| error.to_string())
    })
    .await
    .map_err(|error| error.to_string())?
}

async fn record_gap(store: Store, gap: Gap) {
    let _ = tokio::task::spawn_blocking(move || {
        if let Ok(store) = store.lock() {
            let _ = store.record_gap(&gap);
        }
    })
    .await;
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .try_into()
        .unwrap_or(i64::MAX)
}
