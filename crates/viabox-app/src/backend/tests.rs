use super::*;

#[cfg(windows)]
#[tokio::test]
async fn tray_startup_waits_for_registration_and_respects_shutdown() {
    let (shutdown, quit) = async_channel::bounded(1);
    let (ready, wait) = tokio::sync::oneshot::channel();
    let waiting = await_tray(wait, &quit);
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        _ = &mut waiting => panic!("started before tray registration"),
        _ = tokio::task::yield_now() => {}
    }
    ready.send(()).unwrap();
    assert!(waiting.await);

    let (_ready, wait) = tokio::sync::oneshot::channel();
    shutdown.close();
    assert!(!await_tray(wait, &quit).await);
}

#[test]
fn language_preference_persists_separately_from_the_profile() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("desktop.json");
    assert!(read_desktop(&path).unwrap().is_none());
    for language in [
        crate::i18n::Language::English,
        crate::i18n::Language::Chinese,
        crate::i18n::Language::System,
    ] {
        save_desktop(
            &path,
            DesktopPreferences {
                language,
                silent: true,
                ..Default::default()
            },
        )
        .unwrap();
        let desktop = read_desktop(&path).unwrap().unwrap();
        assert_eq!(desktop.language, language);
        assert!(desktop.silent);
    }
    assert!(!directory.path().join("profile.json").exists());
}

#[tokio::test]
async fn missing_bundled_engine_reports_a_specific_error() {
    let data = tempfile::tempdir().unwrap();
    let mut core = Core::open(CoreOptions {
        data_dir: data.path().into(),
        sing_box: data.path().join("missing-sing-box"),
    })
    .unwrap();

    let failure = apply(&mut core).await.unwrap_err();
    assert_eq!(
        failure.to_string(),
        crate::i18n::tr("backend.engine_missing")
    );
    let restart = reapply(&mut core).await.unwrap_err();
    assert!(restart.is_start_failure());
    assert!(restart.to_string().contains(&failure.to_string()));
}

#[test]
fn only_requested_exits_are_quiet() {
    for code in [Some(0), Some(1), None] {
        let mut exit = sing_box::EngineExit {
            code,
            requested: false,
            success: code == Some(0),
            message: Some("engine stopped".into()),
        };
        let error = worker::unexpected_exit(&exit).unwrap();
        assert!(!error.is_start_failure());
        assert!(error.diagnostic().contains("engine stopped"));

        exit.requested = true;
        assert!(worker::unexpected_exit(&exit).is_none());
    }
}

#[tokio::test]
async fn failed_start_keeps_an_already_enabled_tun_preference() {
    let data = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: data.path().into(),
        sing_box: data.path().join("missing-sing-box"),
    };
    let mut core = Core::open(options.clone()).unwrap();
    let mut profile = core.profile().clone();
    profile.settings.tun_enabled = true;
    core.save_profile(profile).unwrap();
    let (send, events) = async_channel::bounded(1);

    assert!(start_engine(&mut core, None, &send).await.is_err());
    assert!(events.is_empty());

    drop(core);
    assert!(Core::open(options).unwrap().profile().settings.tun_enabled);
}

#[tokio::test]
async fn failed_tun_start_restores_the_saved_profile() {
    let data = tempfile::tempdir().unwrap();
    let options = CoreOptions {
        data_dir: data.path().into(),
        sing_box: data.path().join("missing-sing-box"),
    };
    let mut core = Core::open(options.clone()).unwrap();
    let (send, events) = async_channel::bounded(1);
    assert!(
        start_engine(&mut core, Some(TunSettings::default()), &send)
            .await
            .is_err()
    );
    assert!(
        matches!(events.try_recv(), Ok(Event::Diagnostic(message)) if message.to_string().starts_with(crate::i18n::tr("backend.tun_failed")))
    );
    drop(core);
    let reopened = Core::open(options).unwrap();
    assert!(!reopened.profile().settings.tun_enabled);
}

#[tokio::test]
#[ignore = "requires an isolated sing-box executable in VIABOX_TEST_SING_BOX"]
async fn auto_apply_on_leave_or_idle_restarts_once() {
    let data = tempfile::tempdir().unwrap();
    let mut core = Core::open(CoreOptions {
        data_dir: data.path().into(),
        sing_box: env::var_os("VIABOX_TEST_SING_BOX").unwrap().into(),
    })
    .unwrap();
    let mut profile = core.profile().clone();
    profile.settings.api_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    profile.settings.mixed_port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    core.save_profile(profile).unwrap();
    let (jobs, requests) = async_channel::bounded(4);
    let (stop, quit) = async_channel::bounded(1);
    let (send, events) = async_channel::bounded(8);
    let (visible, visibility) = watch::channel(Streams::for_route(Some("/routing")));
    let (input, last_input) = watch::channel(Instant::now());
    let exercise = async {
        let Event::Engine {
            epoch: Some(initial),
            ..
        } = next_event(&events).await
        else {
            panic!("initial instance did not start");
        };

        edit(&jobs, |profile| profile.settings.udp = false).await;
        tokio::time::sleep(AUTO_APPLY_DELAY / 3).await;
        edit(&jobs, |profile| {
            profile.settings.api_secret = Some("test-key".into())
        })
        .await;
        tokio::time::sleep(AUTO_APPLY_DELAY / 3).await;
        input.send_replace(Instant::now());
        assert!(
            timeout(AUTO_APPLY_DELAY * 3 / 4, next_event(&events))
                .await
                .is_err()
        );
        assert!(matches!(next_event(&events).await, Event::AutoApplyStarted));
        assert!(matches!(
            next_event(&events).await,
            Event::AutoApplyFinished(Ok(()))
        ));
        let Event::Engine {
            epoch: Some(applied),
            ..
        } = next_event(&events).await
        else {
            panic!("new instance did not start");
        };
        assert_ne!(applied, initial);

        edit(&jobs, |profile| profile.settings.udp = true).await;
        input.send_replace(Instant::now());
        visible.send_replace(Streams::default());
        assert!(jobs.send(Command::ApplyPending).await.is_ok());
        assert!(matches!(
            timeout(AUTO_APPLY_DELAY / 2, next_event(&events))
                .await
                .unwrap(),
            Event::AutoApplyStarted
        ));
        assert!(matches!(
            next_event(&events).await,
            Event::AutoApplyFinished(Ok(()))
        ));
        assert!(matches!(
            next_event(&events).await,
            Event::Engine { epoch: Some(on_leave), .. } if on_leave != applied
        ));

        edit(&jobs, |profile| {
            profile.settings.download_test_url = "https://example.com/download".into()
        })
        .await;
        visible.send_replace(Streams::for_route(Some("/settings")));
        assert!(jobs.send(Command::ApplyPending).await.is_ok());
        input.send_replace(Instant::now());
        visible.send_replace(Streams::default());
        assert!(jobs.send(Command::ApplyPending).await.is_ok());
        assert!(
            timeout(
                AUTO_APPLY_DELAY + Duration::from_millis(200),
                next_event(&events)
            )
            .await
            .is_err()
        );
        stop.close();
    };
    tokio::join!(
        run(
            &mut core, requests, quit, visibility, last_input, None, send, 30
        ),
        exercise
    );
}

#[tokio::test]
#[ignore = "uses an isolated loopback sing-box instance"]
async fn scheduled_download_does_not_block_commands_and_applies_once() {
    use std::io::{Read, Write};
    let data = tempfile::tempdir().unwrap();
    let mut core = Core::open(CoreOptions {
        data_dir: data.path().into(),
        sing_box: env::var_os("VIABOX_TEST_SING_BOX").unwrap().into(),
    })
    .unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/sub", listener.local_addr().unwrap());
    let (release, wait) = std::sync::mpsc::channel();
    let (ready, accepted) = tokio::sync::oneshot::channel();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut bytes = [0; 2048];
        assert!(stream.read(&mut bytes).unwrap() > 0);
        ready.send(()).unwrap();
        wait.recv_timeout(Duration::from_secs(15)).unwrap();
        let body = "trojan://test@one.example#One";
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    });
    let mut profile = core.profile().clone();
    let port = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    profile.settings.api_port = port();
    profile.settings.mixed_port = port();
    profile.subscriptions.push(viabox_core::SubscriptionSource {
        id: 1,
        name: "test".into(),
        location: viabox_core::Location::Url(url),
        update_interval_minutes: 1,
        download_route: DownloadRoute::Direct,
        headers: Default::default(),
        updated_at_ms: None,
        usage: None,
        file_name: None,
        nodes: vec![],
        custom_order: false,
    });
    core.save_profile(profile).unwrap();
    let (jobs, requests) = async_channel::bounded(8);
    let (stop, quit) = async_channel::bounded(1);
    let (tx, events) = async_channel::bounded(32);
    let (_visible, visibility) = watch::channel(Streams::default());
    let (_input, last_input) = watch::channel(Instant::now());
    let exercise = async {
        assert!(matches!(
            next_event(&events).await,
            Event::Engine { epoch: Some(_), .. }
        ));
        timeout(Duration::from_secs(6), accepted)
            .await
            .unwrap()
            .unwrap();
        let (reply, ack) = async_channel::bounded(1);
        jobs.send(Command::Mode(OutboundMode::Direct, None, reply))
            .await
            .unwrap();
        timeout(Duration::from_secs(2), ack.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        release.send(()).unwrap();
        loop {
            match next_event(&events).await {
                Event::AutoApplyStarted => break,
                Event::SubscriptionUpdated(_, Err(e)) => panic!("{}", e.diagnostic()),
                _ => {}
            }
        }
        assert!(matches!(
            next_event(&events).await,
            Event::AutoApplyFinished(Ok(()))
        ));
        assert!(matches!(
            next_event(&events).await,
            Event::Engine { epoch: Some(_), .. }
        ));
        stop.close();
    };
    tokio::join!(
        run(
            &mut core, requests, quit, visibility, last_input, None, tx, 30
        ),
        exercise
    );
    server.join().unwrap();
    assert_eq!(core.profile().mode, OutboundMode::Direct);
    assert_eq!(core.profile().nodes()[0].name, "One");
    assert!(!core.has_pending_changes());
}

#[tokio::test]
#[ignore = "requires an isolated sing-box executable in VIABOX_TEST_SING_BOX"]
async fn missing_rule_download_finishes_before_engine_start() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let data = tempfile::tempdir().unwrap();
    let mut core = Core::open(CoreOptions {
        data_dir: data.path().into(),
        sing_box: env::var_os("VIABOX_TEST_SING_BOX").unwrap().into(),
    })
    .unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/rule.json", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0; 2048];
        assert!(stream.read(&mut request).await.unwrap() > 0);

        let body = r#"{"version":3,"rules":[{"domain":"example.test"}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(response.as_bytes()).await.unwrap();
    });

    let port = || {
        std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let mut profile = Profile::default();
    profile.settings.api_port = port();
    profile.settings.mixed_port = port();
    profile.rule_sets.push(viabox_core::RuleSet {
        id: 1,
        name: "missing".into(),
        location: viabox_core::Location::Url(url),
        update_interval_minutes: 0,
        updated_at_ms: None,
        headers: Default::default(),
        format: None,
    });
    core.save_profile(profile).unwrap();

    let (_jobs, requests) = async_channel::bounded(8);
    let (stop, quit) = async_channel::bounded(1);
    let (tx, events) = async_channel::bounded(32);
    let (_visible, visibility) = watch::channel(Streams::default());
    let (_input, last_input) = watch::channel(Instant::now());

    let exercise = async {
        let mut downloaded = false;

        loop {
            match next_event(&events).await {
                Event::RuleSetUpdated(_, Some(result)) => {
                    result.unwrap();
                    downloaded = true;
                }
                Event::Engine { epoch: Some(_), .. } => {
                    assert!(downloaded);
                    break;
                }
                Event::Engine {
                    failure: Some(error),
                    ..
                } => panic!("{}", error.diagnostic()),
                _ => {}
            }
        }

        stop.close();
    };

    tokio::join!(
        run(
            &mut core, requests, quit, visibility, last_input, None, tx, 0
        ),
        exercise
    );
    server.await.unwrap();

    assert!(data.path().join("rule-sets/missing.json").is_file());
    assert!(core.profile().rule_sets[0].updated_at_ms.is_some());
}

async fn next_event(events: &Receiver<Event>) -> Event {
    loop {
        let event = timeout(Duration::from_secs(15), events.recv())
            .await
            .unwrap()
            .unwrap();
        if !matches!(event, Event::Profile(..)) {
            return event;
        }
    }
}

async fn edit(jobs: &Sender<Command>, edit: impl FnOnce(&mut Profile) + Send + 'static) {
    let (saved, wait) = tokio::sync::oneshot::channel();
    assert!(
        jobs.send(Command::Edit(Box::new(edit), saved))
            .await
            .is_ok()
    );
    wait.await.unwrap();
}

#[test]
fn logging_is_opt_in_and_does_not_depend_on_window_visibility() {
    let prefs: DesktopPreferences = serde_json::from_str("{}").unwrap();
    assert!(!prefs.file_logging);
    assert_eq!(prefs.log_file_limit, 7);
    let custom: DesktopPreferences = serde_json::from_str(r#"{"log_file_limit":12}"#).unwrap();
    assert_eq!(custom.log_file_limit, 12);
    let unlimited: DesktopPreferences = serde_json::from_str(r#"{"log_file_limit":0}"#).unwrap();
    assert_eq!(unlimited.log_file_limit, 0);
    assert!(serde_json::from_str::<DesktopPreferences>(r#"{"log_file_limit":-1}"#).is_err());

    let mut streams = Streams::default();
    assert!(!streams.wants_logs());
    streams.file_logging = true;
    for route in [Some("/logs"), Some("/connections"), None] {
        streams.switch(route);
        assert!(streams.wants_logs());
    }

    streams.file_logging = false;
    assert!(!streams.wants_logs());
}

#[test]
fn returning_to_a_page_does_not_accept_old_stream_messages() {
    let mut visible = Streams::default();
    assert!(visible.switch(Some("/connections")));
    let previous = visible;
    assert!(!visible.switch(Some("/connections")));
    assert!(visible.switch(None));
    assert!(!visible.any());
    assert!(visible.switch(Some("/connections")));
    assert!(previous != visible);
}

#[tokio::test]
async fn immediate_shutdown_drains_accepted_saves_with_a_full_event_queue() {
    let data = tempfile::tempdir().unwrap();
    let mut core = Core::open(CoreOptions {
        data_dir: data.path().into(),
        sing_box: data.path().join("missing-sing-box"),
    })
    .unwrap();
    let (jobs, requests) = async_channel::bounded(1);
    let (shutdown, quit) = async_channel::bounded(1);
    let (events, _rx) = async_channel::bounded(1);
    let (_visible, visibility) = watch::channel(Streams::default());
    let (_activity, activity) = watch::channel(Instant::now());
    let mut profile = core.profile().clone();
    profile.settings.mixed_port = 13579;
    jobs.try_send(Command::Save {
        base: core.snapshot(),
        profile: Arc::new(profile),
        edit: 1,
    })
    .unwrap();
    events.try_send(Event::AutoApplyStarted).unwrap();
    jobs.close();
    shutdown.close();
    events.close();
    timeout(
        Duration::from_secs(2),
        run(
            &mut core, requests, quit, visibility, activity, None, events, 30,
        ),
    )
    .await
    .unwrap();
    assert_eq!(core.profile().settings.mixed_port, 13579);
}
