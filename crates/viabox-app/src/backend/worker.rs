use super::*;

pub(super) async fn run(
    core: &mut Core,
    requests: Receiver<Command>,
    quit: Receiver<()>,
    mut visibility: watch::Receiver<Streams>,
    last_input: watch::Receiver<Instant>,
    mut startup_tun: Option<TunSettings>,
    events: Sender<Event>,
    days: u32,
) {
    if let Err(error) = core.recover_system_proxy() {
        let _ = events.try_send(Event::Error(AppError::proxy(error).context("error.proxy")));
    }

    let mut startup_pending = true;
    let mut timers = interval(Duration::from_secs(60));
    timers.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut telemetry = JoinSet::new();
    let mut log_stream = JoinSet::new();
    let mut observed: Option<(Option<String>, Streams)> = None;
    let mut engine_exit = None::<watch::Receiver<Option<sing_box::EngineExit>>>;
    let mut displayed = None;
    let mut scheduler = Scheduler::new(core, days);

    loop {
        // The scheduler can fetch missing rules before sing-box has a usable configuration.
        let mut startup_failure = None;

        if startup_pending && core.engine_info().is_some() {
            startup_pending = false;
        }

        if startup_pending && (!core.engine_executable().is_file() || !core.has_missing_rule_sets())
        {
            startup_pending = false;
            displayed = None;

            startup_failure = tokio::select! {
                biased;
                _ = quit.recv() => break,
                result = start_engine(core, startup_tun.take(), &events) => {
                    result.err().map(AppError::start_failed)
                }
            };
        }

        let info = core.engine_info();
        let proxy = core.system_proxy_state().ok() == Some(SystemProxyState::Managed);
        let epoch = info.map(|info| info.epoch);
        if displayed.as_ref() != Some(&(epoch.clone(), proxy)) {
            displayed = Some((epoch.clone(), proxy));
            let failure = if epoch.is_none() {
                startup_failure.take().or_else(|| {
                    let exit = engine_exit.as_ref()?.borrow();
                    let exit = exit.as_ref()?;
                    unexpected_exit(exit)
                })
            } else {
                None
            };
            tokio::select! {
                biased;
                _ = quit.recv() => break,
                _ = events.send(Event::Engine { epoch: epoch.clone(), proxy, failure }) => {}
            }
        }

        scheduler.sync(core, &events).await;
        let apply_when = scheduler.apply_when;
        let visible = *visibility.borrow_and_update();
        if observed.as_ref() != Some(&(epoch.clone(), visible)) {
            let new_engine = observed.as_ref().is_none_or(|(before, _)| *before != epoch);
            let refresh_logs = new_engine
                || observed
                    .as_ref()
                    .is_none_or(|(_, before)| !before.file_logging || !visible.file_logging);
            if refresh_logs {
                log_stream.abort_all();
            }

            telemetry.abort_all();
            if new_engine {
                engine_exit = epoch.as_ref().and_then(|_| core.engine_exit());
            }
            if visible.any()
                && let Ok(api) = core.api()
            {
                subscribe(
                    &mut telemetry,
                    refresh_logs.then_some(&mut log_stream),
                    api,
                    core.connection_view().ok(),
                    events.clone(),
                    visible,
                    epoch.clone().unwrap_or_default(),
                );
            }
            observed = Some((epoch, visible));
        }

        tokio::select! {
            biased;
            _ = quit.recv() => break,
            changed = async {
                match engine_exit.as_mut() {
                    Some(exit) => exit.changed().await,
                    None => std::future::pending().await,
                }
            } => {
                if changed.is_err() {
                    engine_exit = None;
                }
            }
            request = requests.recv() => {
                let Ok(command) = request else {
                    break;
                };
                command.execute(core, &mut scheduler, &events).await;
            }
            Some(done) = scheduler.next(), if scheduler.busy() => {
                scheduler.complete(done, core, &events).await;
            }
            _ = async {
                if let Some(ApplyWhen::Idle(deadline)) = apply_when {
                    sleep_until(deadline).await;
                }
            }, if apply_when.is_some() => {
                if matches!(apply_when, Some(ApplyWhen::Idle(_))) {
                    let input_deadline = *last_input.borrow() + AUTO_APPLY_DELAY;
                    if input_deadline > Instant::now() {
                        scheduler.apply_when = Some(ApplyWhen::Idle(input_deadline));
                        continue;
                    }
                }
                scheduler.apply_when = None;
                tokio::select! {
                    biased;
                    _ = quit.recv() => break,
                    _ = events.send(Event::AutoApplyStarted) => {}
                }
                let result = tokio::select! {
                    biased;
                    _ = quit.recv() => break,
                    result = reapply(core) => result,
                };
                tokio::select! {
                    biased;
                    _ = quit.recv() => break,
                    _ = events.send(Event::AutoApplyFinished(result)) => {}
                }
            }
            changed = visibility.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            _ = timers.tick() => scheduler.due(core, &events).await,
            _ = telemetry.join_next(), if !telemetry.is_empty() => {}
            _ = log_stream.join_next(), if !log_stream.is_empty() => {}
        }
    }

    requests.close();
    while let Ok(cmd) = requests.try_recv() {
        if matches!(cmd, Command::Save { .. } | Command::Desktop(..)) {
            cmd.execute(core, &mut scheduler, &events).await;
        }
    }

    drop(scheduler);
    telemetry.abort_all();
    log_stream.abort_all();
    if let Err(error) = core.stop().await {
        eprintln!("sing-box shutdown: {error}");
    }
}

pub(super) fn unexpected_exit(exit: &sing_box::EngineExit) -> Option<AppError> {
    if exit.requested {
        return None;
    }

    Some(AppError::exit(exit.code, exit.message.as_deref()))
}

pub(super) async fn start_engine(
    core: &mut Core,
    startup_tun: Option<TunSettings>,
    events: &Sender<Event>,
) -> Result<()> {
    let Some(tun) = startup_tun else {
        return apply(core).await;
    };

    let previous = core.profile().clone();
    let mut draft = previous.clone();
    draft.settings.tun = tun;
    draft.settings.tun_enabled = true;
    let enabled = async {
        core.save_profile(draft).map_err(error)?;
        apply(core).await
    }
    .await;

    match enabled {
        Ok(()) => Ok(()),
        Err(failure) => {
            let failure = failure.context("backend.tun_failed");
            if core.profile().settings.tun_enabled {
                core.save_profile(previous).map_err(error)?;
            }

            let fallback = apply(core).await;
            let event = if fallback.is_ok() {
                Event::Error(failure)
            } else {
                Event::Diagnostic(failure)
            };
            let _ = events.send(event).await;
            fallback
        }
    }
}
