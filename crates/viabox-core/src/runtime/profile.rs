use super::*;

impl Profile {
    pub(super) fn install_rule_sets(
        &mut self,
        bundled: &std::path::Path,
        directory: &std::path::Path,
        existing: usize,
    ) -> io::Result<bool> {
        // Before per-user storage, imported files and remote downloads lived in the bundle.
        let legacy = !directory.try_exists()?;
        let mut changed = false;

        for (index, set) in self.rule_sets.iter_mut().enumerate() {
            let source = match &set.location {
                Location::File(path) if path.parent() == Some(bundled) => path.clone(),
                Location::Url(_) if legacy || index >= existing => {
                    let Ok(format) = set.format() else {
                        continue;
                    };

                    set.managed_path(bundled, format)
                }
                _ => continue,
            };

            let Some(name) = source.file_name() else {
                continue;
            };

            let destination = directory.join(name);

            if !destination.try_exists()? {
                if !source.is_file() {
                    continue;
                }

                atomic_write(&destination, &fs::read(&source)?)?;
            }

            if matches!(set.location, Location::File(_)) {
                set.location = Location::File(destination);
                changed = true;
            }
        }

        fs::create_dir_all(directory)?;
        Ok(changed)
    }

    pub(super) fn initialize_rule_set_times(&mut self, directory: &std::path::Path) -> bool {
        let mut changed = false;
        let now = now_ms();
        for set in &mut self.rule_sets {
            if set.updated_at_ms.is_none()
                && matches!(set.location, Location::Url(_))
                && set.has_file(directory)
            {
                set.updated_at_ms = Some(now);
                changed = true;
            }
        }
        changed
    }
}

impl Core {
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    pub fn snapshot(&self) -> Arc<Profile> {
        self.profile.clone()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn applied_revision(&self) -> u64 {
        self.applied_revision
    }

    pub fn maintain_statistics(&self, before: Option<i64>) -> JoinHandle<Result<(), CoreError>> {
        let store = self.statistics.clone();
        tokio::task::spawn_blocking(move || {
            loop {
                let more = {
                    let mut db = store.lock().map_err(|e| io::Error::other(e.to_string()))?;
                    match before {
                        Some(before) => db.compact_batch(before)?,
                        None => {
                            db.clear()?;
                            false
                        }
                    }
                };
                if !more {
                    break;
                }
                std::thread::yield_now();
            }
            Ok(())
        })
    }

    pub fn has_pending_changes(&self) -> bool {
        self.pending_changes
    }

    pub fn config_revision(&self) -> u64 {
        self.config_revision
    }

    pub fn preview(&self, profile: &Profile) -> Result<ConfigPreview, CoreError> {
        profile
            .preview(&self.engine.work_dir)
            .map_err(CoreError::Config)
    }

    pub fn save_profile(&mut self, mut profile: Profile) -> Result<ConfigPreview, CoreError> {
        profile.normalize_selections();
        profile.initialize_rule_set_times(&self.rule_sets_dir);
        let preview = self.preview(&profile)?;
        self.persist_profile(&profile)?;
        let was_pending = self.pending_changes;
        self.update_pending_changes(&profile, &preview);
        if self.pending_changes != was_pending
            || (self.pending_changes && self.config_differs(&self.profile, &profile, &preview))
        {
            self.config_revision = self.config_revision.wrapping_add(1);
        }
        if !self.pending_changes && self.live().is_some() {
            self.applied_revision = self.config_revision;
        }
        self.profile = Arc::new(profile);
        self.revision += 1;
        Ok(preview)
    }

    fn update_pending_changes(&mut self, profile: &Profile, preview: &ConfigPreview) {
        if let Some(running) = self.live() {
            self.pending_changes = Self::api_differs(&running.profile, profile)
                || running.config.config != preview.config;
        } else if !self.pending_changes {
            self.pending_changes = self.config_differs(self.profile(), profile, preview);
        }
    }

    fn api_differs(baseline: &Profile, profile: &Profile) -> bool {
        baseline.settings.api_port != profile.settings.api_port
            || baseline.settings.api_secret.as_deref().unwrap_or_default()
                != profile.settings.api_secret.as_deref().unwrap_or_default()
    }

    fn config_differs(
        &self,
        baseline: &Profile,
        profile: &Profile,
        preview: &ConfigPreview,
    ) -> bool {
        Self::api_differs(baseline, profile)
            || !self
                .preview(baseline)
                .is_ok_and(|config| config.config == preview.config)
    }

    pub(super) fn accept_runtime_edit(&mut self, profile: Profile) {
        if self.pending_changes
            && let Ok(preview) = self.preview(&profile)
        {
            self.update_pending_changes(&profile, &preview);
            if !self.pending_changes {
                self.applied_revision = self.config_revision;
            }
        }
        self.profile = Arc::new(profile);
        self.revision += 1;
    }
}
