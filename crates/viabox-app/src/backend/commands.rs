use super::*;
use std::sync::Arc;
use viabox_core::{
    NodeTest, NodeTestResults, PublicIp, RuleSet, RuleSetRefresh, SubscriptionSource,
    stats::{MemberBucket, TrafficReport},
};

pub(super) type Reply<T> = Sender<Result<T>>;
type Task<T> = tokio::task::JoinHandle<std::result::Result<T, CoreError>>;
pub(super) type RuleResponse = (RuleSet, RuleSetRefresh);

pub(super) enum Command {
    Save {
        base: Arc<Profile>,
        profile: Arc<Profile>,
        edit: u64,
    },
    Desktop(PathBuf, DesktopPreferences, Reply<()>),
    ApplyPending,
    Restart(Reply<()>),
    Tun(bool, Reply<()>),
    #[cfg(target_os = "linux")]
    TunAccess(Option<bool>, Reply<bool>),
    Mode(OutboundMode, Option<Id>, Reply<()>),
    Select(Id, GroupMember, Reply<()>),
    Proxy(bool, Reply<()>),
    Bypass(Option<String>, Reply<String>),
    Close(Option<String>, Reply<()>),
    ClearLogs(Reply<()>),
    Test(Vec<Id>, NodeTest, Reply<Task<NodeTestResults>>),
    PublicIp(&'static str, Reply<Task<PublicIp>>),
    Members(Option<Id>, i64, Reply<Task<Vec<MemberBucket>>>),
    Report(i64, i64, Reply<Task<TrafficReport>>),
    Refresh(Vec<Id>, Option<DownloadRoute>),
    Subscription(Option<Id>, Box<SubscriptionSource>, Reply<usize>),
    Rule(Id),
    Prepare(Box<RuleSet>, Reply<RuleResponse>),
    Maintain(bool, Reply<Task<()>>),
    #[cfg(test)]
    Edit(
        Box<dyn FnOnce(&mut Profile) + Send>,
        tokio::sync::oneshot::Sender<()>,
    ),
}

pub(super) fn request<T: Send + 'static>(
    cx: &App,
    create: impl FnOnce(Reply<T>) -> Command,
) -> Pending<T> {
    let (tx, rx) = async_channel::bounded(1);
    let queued = cx.global::<Backend>().jobs.try_send(create(tx)).is_ok();
    Box::pin(async move {
        if !queued {
            return Err(AppError::key("backend.busy"));
        }
        rx.recv()
            .await
            .map_err(|_| AppError::key("backend.stopped"))?
    })
}

pub(super) fn action(
    cx: &mut App,
    window: Option<AnyWindowHandle>,
    create: impl FnOnce(Reply<()>) -> Command,
) {
    let response = request(cx, create);
    cx.spawn(async move |cx| {
        if let Err(error) = response.await {
            cx.update(|cx| NOTIFICATIONS.notify(Failure { cx, window, error }));
        }
    })
    .detach();
}

pub(crate) fn public_ip(cx: &App, url: &'static str) -> Pending<Task<PublicIp>> {
    request(cx, |tx| Command::PublicIp(url, tx))
}

pub(crate) fn test_nodes(
    cx: &App,
    targets: Vec<Id>,
    test: NodeTest,
) -> Pending<Task<NodeTestResults>> {
    request(cx, |tx| Command::Test(targets, test, tx))
}

pub(crate) fn members(cx: &App, group: Option<Id>, from: i64) -> Pending<Task<Vec<MemberBucket>>> {
    request(cx, |tx| Command::Members(group, from, tx))
}

pub(crate) fn traffic_report(cx: &App, from: i64, until: i64) -> Pending<Task<TrafficReport>> {
    request(cx, |tx| Command::Report(from, until, tx))
}

pub(crate) fn bypass(cx: &App, value: Option<String>) -> Pending<String> {
    request(cx, |tx| Command::Bypass(value, tx))
}

pub(crate) fn proxy(cx: &mut App, window: AnyWindowHandle, enable: bool) {
    action(cx, Some(window), |tx| Command::Proxy(enable, tx));
}

pub(crate) fn close(cx: &mut App, id: Option<String>) {
    action(cx, cx.active_window(), |tx| Command::Close(id, tx));
}

pub(crate) fn clear_logs(cx: &mut App) {
    let response = request(cx, Command::ClearLogs);
    cx.spawn(async move |cx| {
        let result = response.await;
        cx.update(|cx| match result {
            Ok(()) => crate::state::logs(cx).update(cx, |logs, cx| {
                logs.logs.clear();
                cx.notify();
            }),
            Err(e) => NOTIFICATIONS.notify(Failure {
                cx,
                window: None,
                error: e,
            }),
        });
    })
    .detach();
}

pub(crate) fn mode(
    cx: &mut App,
    window: Option<AnyWindowHandle>,
    mode: OutboundMode,
    group: Option<Id>,
) {
    action(cx, window, |tx| Command::Mode(mode, group, tx));
}

pub(crate) fn select_member(cx: &mut App, window: &Window, group: Id, member: GroupMember) {
    action(cx, Some(window.window_handle()), |tx| {
        Command::Select(group, member, tx)
    });
}

pub(crate) fn refresh(
    cx: &mut App,
    window: Option<AnyWindowHandle>,
    ids: Vec<Id>,
    route: Option<DownloadRoute>,
) {
    if ids.is_empty() {
        NOTIFICATIONS.notify(Failure {
            cx,
            window,
            error: AppError::key("backend.nothing"),
        });
        return;
    }

    if cx
        .global::<Backend>()
        .jobs
        .try_send(Command::Refresh(ids, route))
        .is_err()
    {
        NOTIFICATIONS.notify(Failure {
            cx,
            window,
            error: AppError::key("backend.busy"),
        });
    }
}

pub(crate) fn refresh_rule(cx: &mut App, id: Id, window: AnyWindowHandle) {
    if cx
        .global::<Backend>()
        .jobs
        .try_send(Command::Rule(id))
        .is_err()
    {
        NOTIFICATIONS.notify(Failure {
            cx,
            window: Some(window),
            error: AppError::key("backend.busy"),
        });
    }
}

pub(crate) fn save_subscription(
    cx: &App,
    id: Option<Id>,
    source: SubscriptionSource,
) -> Pending<usize> {
    request(cx, |tx| Command::Subscription(id, Box::new(source), tx))
}

pub(crate) fn prepare_rule(cx: &App, set: RuleSet) -> Pending<RuleResponse> {
    request(cx, |tx| Command::Prepare(Box::new(set), tx))
}

pub(crate) fn maintain(cx: &mut App, clear: bool) {
    let task = request(cx, |tx| Command::Maintain(clear, tx));
    cx.spawn(async move |cx| {
        let result: Result<()> = async {
            task.await?.await??;
            Ok(())
        }
        .await;
        cx.update(|cx| match result {
            Err(e) => NOTIFICATIONS.notify(Failure {
                cx,
                window: None,
                error: e,
            }),
            Ok(()) => NOTIFICATIONS.notify(Completed {
                cx,
                window: None,
                text: crate::i18n::tr("history.done"),
            }),
        });
    })
    .detach();
}

pub(crate) fn save(cx: &mut App) {
    let handle = model(cx);
    let state = handle.read(cx);
    let command = Command::Save {
        base: state.saved.clone(),
        profile: state.profile.clone(),
        edit: state.edit,
    };
    if cx.global::<Backend>().jobs.try_send(command).is_err() {
        handle.update(cx, |v, cx| {
            v.save_failed = true;
            cx.notify();
        });
        NOTIFICATIONS.notify(Failure {
            cx,
            window: None,
            error: AppError::key("backend.busy"),
        });
    }
}

impl Command {
    pub(super) async fn execute(
        self,
        core: &mut Core,
        scheduler: &mut Scheduler,
        events: &Sender<Event>,
    ) {
        match self {
            Self::Save {
                base,
                profile,
                edit,
            } => {
                let mut candidate = Arc::unwrap_or_clone(profile);

                if !Arc::ptr_eq(&base, &core.snapshot()) {
                    candidate.rebase(&base, core.profile());
                }

                match core.save_profile(candidate) {
                    Ok(_) => scheduler.saved_edit = edit,
                    Err(e) => {
                        let _ = events
                            .send(Event::SaveFailed(
                                edit,
                                AppError::from(e).context("error.save"),
                            ))
                            .await;
                    }
                }
            }
            Self::Desktop(path, desktop, tx) => {
                let days = desktop.history_days;
                let result = save_desktop(&path, desktop);

                if result.is_ok() {
                    scheduler.set_retention(days);
                }

                let _ = tx.try_send(result);
            }
            Self::ApplyPending => scheduler.leave(core),
            Self::Restart(tx) => {
                scheduler.apply_when = None;
                let _ = tx.try_send(reapply(core).await);
            }
            #[cfg(target_os = "linux")]
            Self::TunAccess(change, tx) => {
                tokio::spawn(async move {
                    let result = crate::tun_access::authorization(change).await;
                    let _ = tx.try_send(result);
                });
            }
            Self::Tun(enable, tx) => {
                let previous = core.profile().clone();
                let mut draft = previous.clone();
                draft.settings.tun_enabled = enable;
                let result = async {
                    core.save_profile(draft)?;
                    if let Err(e) = reapply(core).await {
                        core.save_profile(previous)?;
                        return Err(e);
                    }
                    Ok(())
                }
                .await;
                let _ = tx.try_send(result);
            }
            Self::Mode(mode, group, tx) => {
                let result = if let Some(id) = group {
                    core.set_global_group(id).await
                } else {
                    core.set_mode(mode).await
                };

                let _ = tx.try_send(result.map_err(error));
            }
            Self::Select(group, member, tx) => {
                let result = core.select_group_member(group, member).await;
                if result.is_ok() {
                    let _ = events.send(Event::Selected(group, member)).await;
                }

                let _ = tx.try_send(result.map_err(error));
            }
            Self::Proxy(on, tx) => {
                let _ = tx.try_send(
                    core.set_system_proxy(on)
                        .await
                        .map(|_| ())
                        .map_err(|e| AppError::proxy(e).context("error.proxy")),
                );
            }
            Self::Bypass(value, tx) => {
                let result = if let Some(v) = value {
                    core.set_system_proxy_bypass(&v)
                } else {
                    core.system_proxy_bypass()
                };

                let _ = tx.try_send(result.map_err(AppError::proxy));
            }
            Self::Close(id, tx) => {
                let result = async {
                    let api = core.api()?;
                    if let Some(id) = id {
                        api.close_connection(&id).await?;
                    } else {
                        api.close_all_connections().await?;
                    }
                    Ok(())
                }
                .await;
                let _ = tx.try_send(result);
            }
            Self::ClearLogs(tx) => {
                let result = async {
                    if let Ok(api) = core.api() {
                        api.clear_logs().await?;
                    }
                    Ok(())
                }
                .await;
                let _ = tx.try_send(result);
            }
            Self::Test(ids, kind, tx) => {
                let _ = tx.try_send(core.start_node_tests(ids, kind).map_err(error));
            }
            Self::PublicIp(url, tx) => {
                let _ = tx.try_send(
                    core.public_ip_request(url)
                        .map(|r| tokio::spawn(r.fetch()))
                        .map_err(error),
                );
            }
            Self::Members(group, from, tx) => {
                let _ = tx.try_send(Ok(core.member_traffic(group, from)));
            }
            Self::Report(from, until, tx) => {
                let _ = tx.try_send(Ok(core.traffic_report(from, until)));
            }
            Self::Refresh(ids, route) => {
                for id in ids {
                    scheduler
                        .source(core, Some(id), None, route, None, events)
                        .await;
                }
            }
            Self::Subscription(id, source, tx) => {
                scheduler
                    .source(core, id, Some(*source), None, Some(tx), events)
                    .await
            }
            Self::Rule(id) => {
                if let Some(set) = core.profile().rule_sets.iter().find(|s| s.id == id) {
                    scheduler.rule(core, set.clone(), None, events).await;
                }
            }
            Self::Prepare(set, tx) => scheduler.rule(core, *set, Some(tx), events).await,
            Self::Maintain(clear, tx) => {
                let cutoff = if clear {
                    None
                } else {
                    Some(scheduler.cutoff())
                };
                let _ = tx.try_send(Ok(core.maintain_statistics(cutoff)));
            }
            #[cfg(test)]
            Self::Edit(edit, done) => {
                let mut profile = core.profile().clone();
                edit(&mut profile);
                core.save_profile(profile).unwrap();
                let _ = done.send(());
            }
        }
    }
}
