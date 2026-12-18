use super::*;

pub(super) enum Event {
    Engine {
        epoch: Option<String>,
        proxy: bool,
        failure: Option<AppError>,
    },
    AutoApplyStarted,
    AutoApplyFinished(Result<()>),
    Profile(Arc<Profile>, u64, bool),
    SaveFailed(u64, AppError),
    Selected(Id, GroupMember),
    Live(String, Streams, Box<Event>),
    Status(Status),
    Connections(ConnectionView),
    Groups(Groups),
    Outbounds(OutboundList),
    Logs(Log),
    SubscriptionUpdating(Id),
    SubscriptionUpdated(Id, Result<()>),
    SubscriptionWarning(AppError),
    RuleSetUpdated(viabox_core::RuleSet, Option<Result<i64>>),
    Error(AppError),
    Diagnostic(AppError),
}

pub(super) fn receive_event(event: Event, cx: &mut App) {
    let event = if let Event::Live(epoch, streams, event) = event {
        let current = *cx.global::<Backend>().visible.borrow();
        let background_log =
            matches!(&*event, Event::Logs(_)) && streams.file_logging && current.file_logging;
        if model(cx).read(cx).engine_epoch.as_ref() != Some(&epoch)
            || (current != streams && !background_log)
        {
            return;
        }
        *event
    } else {
        event
    };

    match event {
        Event::Profile(profile, edit, pending) => {
            let level = profile.settings.log_level.into();
            logs(cx).update(cx, |logs, _| logs.level = level);
            model(cx).update(cx, |v, cx| {
                v.accept(profile, edit);
                v.pending_apply = pending;
                cx.notify();
            });
            return;
        }
        Event::SaveFailed(edit, e) => {
            model(cx).update(cx, |v, cx| {
                if edit == v.edit {
                    v.save_failed = true;
                    cx.notify();
                }
            });
            NOTIFICATIONS.notify(Failure {
                cx,
                window: None,
                error: e,
            });
            return;
        }
        Event::Status(data) => {
            runtime(cx).update(cx, |v, cx| {
                v.receive_status(data);
                cx.notify();
            });
            return;
        }
        Event::Connections(data) => {
            connections(cx).update(cx, |v, cx| {
                v.receive_connections(model(cx).read(cx), data);
                cx.notify();
            });
            return;
        }
        Event::Logs(data) => {
            logs(cx).update(cx, |v, cx| {
                v.receive_logs(data);
                cx.notify();
            });
            return;
        }
        Event::SubscriptionWarning(e) => {
            NOTIFICATIONS.notify(SubscriptionWarning {
                cx,
                window: None,
                error: e,
            });
            return;
        }
        Event::Diagnostic(error) => {
            logs(cx).update(cx, |state, cx| {
                state.log(false, crate::state::Level::Error, error.diagnostic());
                cx.notify();
            });
            return;
        }
        Event::Error(error) => {
            NOTIFICATIONS.notify(Failure {
                cx,
                window: None,
                error,
            });
            return;
        }
        Event::AutoApplyFinished(result) => {
            model(cx).update(cx, |model, cx| {
                model.applying_changes = false;
                cx.notify();
            });
            if let Err(error) = result {
                if error.is_start_failure() {
                    NOTIFICATIONS.notify(EngineFailure::new(cx, error));
                } else {
                    NOTIFICATIONS.notify(Failure {
                        cx,
                        window: None,
                        error: error.context("backend.apply_failed"),
                    });
                }
            }
            return;
        }
        _ => {}
    }

    let failure = match &event {
        Event::Engine { failure, .. } => failure.clone(),
        _ => None,
    };
    let visible = *cx.global::<Backend>().visible.borrow();
    if let Event::Outbounds(data) = event {
        crate::state::tests(cx).update(cx, |state, cx| {
            state.receive_outbounds(data, &model(cx).read(cx).nodes);
            cx.notify();
        });
        return;
    }

    if matches!(
        event,
        Event::SubscriptionUpdating(..)
            | Event::SubscriptionUpdated(..)
            | Event::RuleSetUpdated(..)
    ) {
        crate::state::refresh(cx).update(cx, |model, cx| {
            let profile = crate::state::model(cx).read(cx);
            match event {
                Event::SubscriptionUpdating(id) => {
                    if profile.subscriptions.iter().any(|source| source.id == id) {
                        model
                            .subscription_updates
                            .insert(id, SubscriptionUpdate::Updating);
                    }
                }
                Event::SubscriptionUpdated(id, result) => match result {
                    Ok(()) => {
                        model.subscription_updates.remove(&id);
                    }
                    Err(error) => {
                        if profile.subscriptions.iter().any(|source| source.id == id) {
                            model
                                .subscription_updates
                                .insert(id, SubscriptionUpdate::Failed(error));
                        }
                    }
                },
                Event::RuleSetUpdated(source, result) => {
                    if profile.rule_sets.iter().any(|s| {
                        s.id == source.id
                            && s.location == source.location
                            && s.headers == source.headers
                    }) {
                        let progress = model.progress.entry(source.id).or_default();
                        if let Some(result) = result {
                            progress.record_download(result);
                        } else {
                            progress.download = RuleSetDownload::Updating;
                        }
                    }
                }
                _ => unreachable!(),
            }
            cx.notify();
        });
        return;
    }

    model(cx).update(cx, |model, cx| {
        match event {
            Event::Engine {
                epoch,
                proxy,
                failure,
            } => {
                if matches!(model.engine_status, EngineStatus::Starting) {
                    model.tun_changing = false;
                }
                model.engine_status = if epoch.is_some() {
                    EngineStatus::Running
                } else if let Some(failure) = failure {
                    EngineStatus::Failed(failure)
                } else {
                    EngineStatus::Stopped
                };
                let changed = model.engine_epoch != epoch;
                model.engine_epoch = epoch;
                model.proxy = proxy;
                if changed || !model.is_running() {
                    connections(cx).update(cx, |v, cx| {
                        v.connection_rows.clear();
                        v.connections_by_id.clear();
                        cx.notify();
                    });
                    runtime(cx).update(cx, |v, cx| {
                        *v = Default::default();
                        cx.notify();
                    });
                    model.runtime_groups.clear();
                }
            }
            Event::AutoApplyStarted => model.applying_changes = true,
            Event::Selected(group, member) => {
                model.runtime_groups.insert(group, member);
            }
            Event::Groups(groups) if visible.groups => {
                model.runtime_groups = groups
                    .group
                    .into_iter()
                    .filter_map(|group| {
                        let Some(GroupMember::Group(id)) = group_member(&group.tag) else {
                            return None;
                        };
                        Some((id, group_member(&group.selected)?))
                    })
                    .collect();
            }
            _ => return,
        }
        cx.notify();
    });

    if let Some(error) = failure {
        NOTIFICATIONS.notify(EngineFailure::new(cx, error));
    }
}
