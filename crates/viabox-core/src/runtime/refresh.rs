use super::*;

pub struct SubscriptionFetch {
    source: SubscriptionSource,
    route: sources::HttpRoute,
    work_dir: PathBuf,
    original: Option<(Location, sources::RequestHeaders)>,
    id: Option<Id>,
    edit: bool,
}

pub struct SubscriptionResult {
    request: SubscriptionFetch,
    download: sources::ParsedDownload,
}

impl SubscriptionFetch {
    pub async fn run(self) -> Result<SubscriptionResult, CoreError> {
        let mut headers = self.source.headers.clone();
        if !headers
            .keys()
            .any(|h| h.eq_ignore_ascii_case("cache-control"))
        {
            headers.insert("cache-control".into(), "no-cache".into());
        }
        let download = sources::fetch(
            &self.source.location,
            &self.work_dir,
            &self.route,
            &headers,
            SUBSCRIPTION_LIMIT,
        )
        .await
        .map_err(CoreError::Download)?;
        let download = tokio::task::spawn_blocking(move || sources::parse_download(download))
            .await
            .map_err(io::Error::other)??;
        Ok(SubscriptionResult {
            request: self,
            download,
        })
    }
}

pub struct RuleFetch {
    set: RuleSet,
    engine: EngineOptions,
    original: Option<RuleSet>,
}

pub struct RuleResult {
    set: RuleSet,
    original: Option<RuleSet>,
    data: Vec<u8>,
}

impl RuleFetch {
    pub async fn run(self) -> Result<RuleResult, CoreError> {
        let mut set = self.set;
        let download = sources::fetch(
            &set.location,
            &self.engine.work_dir,
            &sources::HttpRoute::Default,
            &set.headers,
            RULE_SET_LIMIT,
        )
        .await
        .map_err(CoreError::Download)?;

        if set.name.trim().is_empty() {
            set.name = download
                .file_name
                .or_else(|| set.location.default_name())
                .ok_or_else(|| {
                    CoreError::Download(crate::DownloadError::Invalid(
                        "rule set has no file name".into(),
                    ))
                })?;
        }

        let format = if set.format.is_some() {
            set.format().map_err(CoreError::Profile)?
        } else if download.data.starts_with(b"SRS") {
            RuleSetFormat::Binary
        } else if download
            .data
            .iter()
            .copied()
            .find(|byte| !byte.is_ascii_whitespace())
            == Some(b'{')
        {
            RuleSetFormat::Source
        } else {
            set.format().map_err(CoreError::Profile)?
        };

        set.format = Some(format);
        let temp = tempfile::tempdir_in(&self.engine.work_dir)?;
        let staged = temp.path().join(format.file_name());
        tokio::fs::write(&staged, &download.data).await?;
        self.engine
            .check_rule_set(&staged, format == RuleSetFormat::Binary)
            .await?;

        Ok(RuleResult {
            set,
            original: self.original,
            data: download.data,
        })
    }
}

impl Core {
    pub fn subscription_request(
        &self,
        id: Option<Id>,
        edit: Option<SubscriptionSource>,
        route: Option<DownloadRoute>,
    ) -> Result<SubscriptionFetch, CoreError> {
        let old: Option<&SubscriptionSource> =
            self.profile.subscriptions.iter().find(|s| Some(s.id) == id);
        if id.is_some() && old.is_none() {
            return Err(CoreError::Profile("subscription does not exist".into()));
        }
        let editing = edit.is_some();
        let mut source = edit
            .or_else(|| old.cloned())
            .ok_or_else(|| CoreError::Profile("missing source".into()))?;
        source.nodes.clear();
        Ok(SubscriptionFetch {
            route: self
                .subscription_route(&source.location, route.unwrap_or(source.download_route))?,
            source,
            work_dir: self.engine.work_dir.clone(),
            original: old.map(|s| (s.location.clone(), s.headers.clone())),
            id,
            edit: editing,
        })
    }

    pub fn commit_subscription(
        &mut self,
        result: SubscriptionResult,
    ) -> Result<(Id, RefreshReport), CoreError> {
        let SubscriptionResult { request, download } = result;
        let mut profile = self.profile().clone();
        let mut source = request.source;
        let id = if let Some(id) = request.id {
            let old = profile
                .subscriptions
                .iter_mut()
                .find(|s| {
                    s.id == id
                        && request
                            .original
                            .as_ref()
                            .is_some_and(|(location, headers)| {
                                *location == s.location && *headers == s.headers
                            })
                })
                .ok_or_else(|| CoreError::Profile("subscription changed during download".into()))?;
            if request.edit {
                source.nodes = std::mem::take(&mut old.nodes);
                source.custom_order = old.custom_order;
                source.id = id;
                *old = source;
            }
            id
        } else {
            source.id = profile.allocate_id().map_err(CoreError::Profile)?;
            let id = source.id;
            profile.subscriptions.push(source);
            id
        };

        let report =
            sources::refresh(&mut profile, id, download, now_ms()).map_err(CoreError::Download)?;
        self.save_profile(profile)?;
        Ok((id, report))
    }

    pub async fn refresh_subscription(
        &mut self,
        id: Id,
        route: Option<DownloadRoute>,
    ) -> Result<RefreshReport, CoreError> {
        let result = self
            .subscription_request(Some(id), None, route)?
            .run()
            .await?;
        self.commit_subscription(result).map(|(_, r)| r)
    }

    pub async fn save_subscription(
        &mut self,
        id: Option<Id>,
        source: SubscriptionSource,
    ) -> Result<(Id, RefreshReport), CoreError> {
        let result = self
            .subscription_request(id, Some(source), None)?
            .run()
            .await?;
        self.commit_subscription(result)
    }

    pub fn rule_request(&self, set: RuleSet) -> RuleFetch {
        let original = self
            .profile
            .rule_sets
            .iter()
            .find(|s| s.id == set.id)
            .cloned();

        RuleFetch {
            engine: self.engine.clone(),
            original,
            set,
        }
    }

    pub fn prepare_rule(&self, result: RuleResult) -> Result<(RuleSet, RuleSetRefresh), CoreError> {
        let RuleResult {
            mut set,
            original,
            data,
        } = result;
        if let Some(old) = original
            && !self.profile.rule_sets.iter().any(|s| {
                s.id == old.id
                    && s.name == old.name
                    && s.location == old.location
                    && s.headers == old.headers
                    && s.format == old.format
                    && s.update_interval_minutes == old.update_interval_minutes
                    && s.updated_at_ms == old.updated_at_ms
            })
        {
            return Err(CoreError::Profile(
                "rule set changed during download".into(),
            ));
        }
        let format = set.format().map_err(CoreError::Profile)?;
        let path = set.managed_path(&self.rule_sets_dir, format);
        for other in &self.profile.rule_sets {
            if other.id == set.id {
                continue;
            }
            let other_path = match &other.location {
                Location::Url(_) => other.managed_path(
                    &self.rule_sets_dir,
                    other.format().map_err(CoreError::Profile)?,
                ),
                Location::File(path) => self.engine.work_dir.join(path),
            };
            if other.name == set.name
                || other_path
                    .to_string_lossy()
                    .eq_ignore_ascii_case(&path.to_string_lossy())
            {
                return Err(CoreError::Profile("duplicate rule set name or file".into()));
            }
        }
        atomic_write(&path, &data)?;
        let updated_at_ms = now_ms();
        match &set.location {
            Location::File(_) => {
                set.location = Location::File(path.clone());
                set.updated_at_ms = None;
            }
            Location::Url(_) => set.updated_at_ms = Some(updated_at_ms),
        }
        Ok((
            set,
            RuleSetRefresh {
                path,
                updated_at_ms,
            },
        ))
    }

    pub fn commit_rule(
        &mut self,
        result: RuleResult,
    ) -> Result<(RuleSet, RuleSetRefresh), CoreError> {
        let (set, refresh) = self.prepare_rule(result)?;
        let mut profile = self.profile().clone();
        let current = profile
            .rule_sets
            .iter_mut()
            .find(|s| s.id == set.id)
            .ok_or_else(|| CoreError::Profile("missing rule set".into()))?;
        *current = set.clone();
        self.save_profile(profile)?;
        Ok((set, refresh))
    }

    pub async fn refresh_rule_set(&mut self, id: Id) -> Result<RuleSetRefresh, CoreError> {
        let set = self
            .profile
            .rule_sets
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| CoreError::Profile("missing rule set".into()))?;
        let result = self.rule_request(set.clone()).run().await?;
        self.commit_rule(result).map(|(_, r)| r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_updates_persist_the_success_time_independently_of_file_changes() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("data/rule-sets");
        let options = CoreOptions {
            data_dir: root.path().join("data"),
            sing_box: "unused".into(),
        };
        let mut core = Core::open(options.clone()).unwrap();
        let mut profile = Profile::default();
        let set = RuleSet {
            id: 1,
            name: "custom".into(),
            location: Location::Url("https://example.test/other.srs".into()),
            update_interval_minutes: 5,
            updated_at_ms: None,
            headers: Default::default(),
            format: Some(RuleSetFormat::Binary),
        };
        profile.rule_sets.push(set.clone());
        core.save_profile(profile).unwrap();

        assert!(core.engine_info().is_none());
        assert_eq!(core.due_rule_sets(0), [set.id]);

        let (_, refresh) = core
            .commit_rule(RuleResult {
                original: Some(set.clone()),
                set,
                data: b"SRS\x01fixture".to_vec(),
            })
            .unwrap();
        assert_eq!(
            refresh.path,
            fs::canonicalize(directory.join("custom.srs")).unwrap()
        );
        assert!(!options.data_dir.join("engine/rule-sets").exists());
        let updated = refresh.updated_at_ms;
        drop(core);

        File::options()
            .write(true)
            .open(&refresh.path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000))
            .unwrap();
        let mut reopened = Core::open(options).unwrap();
        assert_eq!(reopened.profile().rule_sets[0].updated_at_ms, Some(updated));
        assert!(reopened.due_rule_sets(updated + 299_999).is_empty());
        assert_eq!(reopened.due_rule_sets(updated + 300_000), [1]);
        let mut profile = reopened.profile().clone();
        profile.rule_sets[0].update_interval_minutes = 0;
        reopened.save_profile(profile).unwrap();
        fs::remove_file(refresh.path).unwrap();
        assert_eq!(reopened.due_rule_sets(i64::MAX), [1]);
    }
}
