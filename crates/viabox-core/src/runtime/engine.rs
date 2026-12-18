use super::*;

impl Core {
    pub async fn start(&mut self, permissions: EnginePermissions) -> Result<(), CoreError> {
        if self.live().is_some() {
            return Err(CoreError::AlreadyRunning);
        }

        self.stop().await?;
        let profile = self.profile().clone();
        let config = self.preview(&profile)?;
        self.launch(profile, config, permissions).await?;
        self.pending_changes = false;
        self.applied_revision = self.config_revision;
        Ok(())
    }

    pub async fn stop(&mut self) -> Result<(), CoreError> {
        let Some(running) = self.running.as_ref() else {
            return Ok(());
        };

        self.lock_proxy()?.restore(Some(running.engine.epoch()))?;
        let result = if let Some(running) = self.running.as_mut()
            && running.engine.is_running()
        {
            running.engine.stop().await
        } else {
            Ok(())
        };

        if self.live().is_none()
            && let Some(mut ended) = self.running.take()
        {
            if timeout(Duration::from_secs(4), &mut ended.observer)
                .await
                .is_err()
            {
                ended.observer.abort();
            }
            self.lock_statistics()?.set_live_epoch(None);
        }
        Ok(result?)
    }

    pub async fn apply(&mut self, permissions: EnginePermissions) -> Result<(), CoreError> {
        let profile = self.profile().clone();
        let config = self.check(&profile).await?;

        if !permissions.tun
            && config.config["inbounds"]
                .as_array()
                .is_some_and(|inbounds| inbounds.iter().any(|inbound| inbound["type"] == "tun"))
        {
            return Err(CoreError::Profile(
                "TUN needs explicit start permission".into(),
            ));
        }
        let prior = self.live().map(|running| {
            (
                running.profile.clone(),
                running.config.clone(),
                running.permissions,
            )
        });
        let restore_proxy = self.system_proxy_state()? == SystemProxyState::Managed;
        self.stop().await?;
        let result = self
            .launch_with_proxy(profile, config, permissions, restore_proxy)
            .await;

        if let Err(error) = result {
            let cleanup = self.stop().await;
            let recovery = match (prior, cleanup) {
                (_, Err(error)) => {
                    Recovery::Failed(format!("could not stop failed instance: {error}"))
                }
                // Restoring a TUN instance would prompt again after a failed authorization.
                #[cfg(target_os = "linux")]
                (Some((_, _, prior)), Ok(()))
                    if prior.tun
                        && matches!(
                            error,
                            CoreError::Engine(
                                EngineError::TunPermission(_)
                                    | EngineError::AppImageAuthorization(_)
                            )
                        ) =>
                {
                    return Err(error);
                }
                (Some((profile, config, permissions)), Ok(())) => {
                    match self
                        .launch_with_proxy(profile, config, permissions, restore_proxy)
                        .await
                    {
                        Ok(()) => Recovery::Restored,
                        Err(error) => {
                            let cleanup = self.stop().await;
                            Recovery::Failed(match cleanup {
                                Ok(()) => error.to_string(),
                                Err(cleanup) => {
                                    format!("{error}; cleanup failed: {cleanup}")
                                }
                            })
                        }
                    }
                }
                (None, Ok(())) => Recovery::None,
            };

            return Err(CoreError::Apply {
                application: Box::new(error),
                recovery,
            });
        }

        self.pending_changes = false;
        self.applied_revision = self.config_revision;
        Ok(())
    }

    pub async fn select_group_member(
        &mut self,
        group: Id,
        member: GroupMember,
    ) -> Result<(), CoreError> {
        let mut profile = self.profile().clone();
        select(&mut profile, group, member)?;
        let group_tag = member_tag(GroupMember::Group(group));
        let outbound_tag = member_tag(member);

        if let Some(running) = self.live() {
            let mut active = running.profile.clone();
            let configured =
                running.config.config["outbounds"]
                    .as_array()
                    .is_some_and(|outbounds| {
                        outbounds.iter().any(|outbound| {
                            outbound["tag"] == group_tag
                                && outbound["type"] == "selector"
                                && outbound["outbounds"].as_array().is_some_and(|members| {
                                    members.iter().any(|tag| tag == &outbound_tag)
                                })
                        })
                    });

            if !configured || select(&mut active, group, member).is_err() {
                return Err(CoreError::StrategyConfigNotApplied);
            }

            let previous = running
                .profile
                .groups
                .iter()
                .find(|entry| entry.id == group)
                .and_then(|entry| {
                    entry.current_member(&running.profile.nodes(), &running.profile.groups)
                });
            let api = running.engine.api().clone();
            api.select(&group_tag, &outbound_tag).await?;

            if let Err(error) = self.persist_profile(&profile) {
                if let Some(previous) = previous {
                    let _ = api.select(&group_tag, &member_tag(previous)).await;
                }
                return Err(error);
            }

            if let Some(running) = &mut self.running {
                running.profile = active;
                set_selector_default(&mut running.config, &group_tag, &outbound_tag);
            }

            self.accept_runtime_edit(profile);
        } else {
            self.save_profile(profile)?;
        }

        Ok(())
    }

    pub async fn set_mode(&mut self, mode: OutboundMode) -> Result<(), CoreError> {
        self.set_mode_and_group(mode, self.profile.global_group)
            .await
    }

    pub async fn set_global_group(&mut self, group: Id) -> Result<(), CoreError> {
        self.set_mode_and_group(OutboundMode::Global, Some(group))
            .await
    }

    async fn set_mode_and_group(
        &mut self,
        mode: OutboundMode,
        global_group: Option<Id>,
    ) -> Result<(), CoreError> {
        let mut profile = self.profile().clone();
        set_mode(&mut profile, mode, global_group)?;

        if let Some(running) = self.live() {
            let mut active = running.profile.clone();
            set_mode(&mut active, mode, global_group)?;
            let previous = running.profile.clone();
            let api = running.engine.api().clone();

            if let Err(error) = apply_mode(&api, &active).await {
                let _ = apply_mode(&api, &previous).await;
                return Err(error);
            }

            if let Err(error) = self.persist_profile(&profile) {
                let _ = apply_mode(&api, &previous).await;
                return Err(error);
            }

            if let Some(running) = &mut self.running {
                running.profile = active;
                if let Some(group) = global_group {
                    set_selector_default(
                        &mut running.config,
                        GLOBAL_TAG,
                        &member_tag(GroupMember::Group(group)),
                    );
                }
            }
            self.accept_runtime_edit(profile);
        } else {
            self.save_profile(profile)?;
        }
        Ok(())
    }

    pub(super) fn live(&self) -> Option<&Running> {
        self.running
            .as_ref()
            .filter(|running| running.engine.is_running())
    }

    async fn launch_with_proxy(
        &mut self,
        profile: Profile,
        config: ConfigPreview,
        permissions: StartPermissions,
        restore_proxy: bool,
    ) -> Result<(), CoreError> {
        self.launch(profile, config, permissions).await?;

        if restore_proxy {
            self.set_system_proxy(true).await?;
        }

        Ok(())
    }

    async fn launch(
        &mut self,
        profile: Profile,
        config: ConfigPreview,
        permissions: StartPermissions,
    ) -> Result<(), CoreError> {
        let options = self.engine_options(&profile);
        let mut engine = options.start(&config.config, permissions).await?;

        if let Err(error) = restore_runtime_choices(engine.api(), &profile, &config).await {
            let _ = engine.stop().await;
            return Err(error);
        }

        self.lock_statistics()?
            .set_live_epoch(Some(engine.epoch().into()));
        let (updates, connections) = watch::channel(ConnectionView::default());
        let observer = tokio::spawn(observe(
            engine.api().clone(),
            engine.epoch().into(),
            config.groups(),
            self.statistics.clone(),
            updates,
            engine.exit_events(),
        ));
        let proxy = self.proxy.clone();
        let epoch = engine.epoch().to_owned();
        let mut exit = engine.exit_events();

        tokio::spawn(async move {
            wait_exit(&mut exit).await;
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(proxy) = proxy.lock() {
                    let _ = proxy.restore(Some(&epoch));
                }
            })
            .await;
        });
        self.running = Some(Running {
            engine,
            profile,
            config,
            permissions,
            connections,
            observer,
        });
        Ok(())
    }
}

fn select(profile: &mut Profile, id: Id, member: GroupMember) -> Result<(), CoreError> {
    let nodes = profile.nodes();
    let group = profile
        .groups
        .iter_mut()
        .find(|group| group.id == id)
        .ok_or_else(|| CoreError::Profile("strategy group does not exist".into()))?;
    if group.automatic {
        return Err(CoreError::AutomaticStrategyGroup);
    }

    if !group.choices(&nodes).contains(&member) {
        return Err(CoreError::Profile(
            "member is not selectable in this strategy group".into(),
        ));
    }

    group.selected = Some(member);
    Ok(())
}

fn set_mode(profile: &mut Profile, mode: OutboundMode, group: Option<Id>) -> Result<(), CoreError> {
    if mode == OutboundMode::Global && group.is_none() {
        return Err(CoreError::Profile(
            "global mode needs a strategy group".into(),
        ));
    }

    if group.is_some_and(|id| !profile.groups.iter().any(|group| group.id == id)) {
        return Err(CoreError::Profile(
            "global strategy group does not exist".into(),
        ));
    }

    profile.global_group = group;
    profile.mode = mode;
    Ok(())
}

async fn apply_mode(api: &ApiClient, profile: &Profile) -> Result<(), CoreError> {
    if let Some(id) = profile.global_group {
        api.select(GLOBAL_TAG, &member_tag(GroupMember::Group(id)))
            .await?;
    }

    api.set_mode(profile.mode.as_str()).await?;
    Ok(())
}

async fn restore_runtime_choices(
    api: &ApiClient,
    profile: &Profile,
    config: &ConfigPreview,
) -> Result<(), CoreError> {
    if let Some(outbounds) = config.config["outbounds"].as_array() {
        for outbound in outbounds {
            if outbound["type"] != "selector" {
                continue;
            }
            if let (Some(group), Some(member)) =
                (outbound["tag"].as_str(), outbound["default"].as_str())
                && (group == GLOBAL_TAG || group.starts_with("group-"))
            {
                api.select(group, member).await?;
            }
        }
    }

    api.set_mode(profile.mode.as_str()).await?;
    Ok(())
}

fn set_selector_default(config: &mut ConfigPreview, group_tag: &str, outbound_tag: &str) {
    for value in [&mut config.base, &mut config.config] {
        if let Some(outbounds) = value["outbounds"].as_array_mut()
            && let Some(group) = outbounds
                .iter_mut()
                .find(|outbound| outbound["tag"] == group_tag)
        {
            group["default"] = serde_json::json!(outbound_tag);
        }
    }
}
