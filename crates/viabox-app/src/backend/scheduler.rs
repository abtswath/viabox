use super::commands::{Reply, RuleResponse};
use super::*;
use std::{collections::HashSet, sync::Arc};
use viabox_core::{RuleResult, RuleSet, SubscriptionResult, SubscriptionSource};

enum Update {
    Source(Option<Id>, Option<Reply<usize>>),
    Rule(RuleSet, Option<Reply<RuleResponse>>),
}

enum Download {
    Source(SubscriptionResult),
    Rule(RuleResult),
}

pub(super) enum Finished {
    Source(Option<Id>, Result<SubscriptionResult>, Option<Reply<usize>>),
    Rule(RuleSet, Result<RuleResult>, Option<Reply<RuleResponse>>),
}

pub(super) struct Scheduler {
    pub apply_when: Option<ApplyWhen>,
    pub saved_edit: u64,
    retention: u32,
    version: u64,
    revision: u64,
    pending: bool,
    tasks: JoinSet<Result<Download>>,
    updates: HashMap<tokio::task::Id, Update>,
    sources: HashSet<Id>,
    rules: HashSet<Id>,
    failures: HashMap<Id, i64>,
    slots: Arc<tokio::sync::Semaphore>,
    last_maintenance: Option<i64>,
}

impl Scheduler {
    pub fn new(core: &Core, days: u32) -> Self {
        Self {
            apply_when: None,
            saved_edit: 0,
            retention: days,
            version: core.config_revision(),
            revision: core.revision(),
            pending: core.has_pending_changes(),
            tasks: JoinSet::new(),
            updates: HashMap::new(),
            sources: HashSet::new(),
            rules: HashSet::new(),
            failures: HashMap::new(),
            slots: Arc::new(tokio::sync::Semaphore::new(4)),
            last_maintenance: None,
        }
    }

    pub fn set_retention(&mut self, days: u32) {
        if self.retention != days {
            self.retention = days;
            self.last_maintenance = None;
        }
    }

    pub fn cutoff(&self) -> i64 {
        if self.retention == 0 {
            return 0;
        }
        crate::state::start_of_day(crate::state::today() - i64::from(self.retention))
    }

    pub fn leave(&mut self, core: &Core) {
        if core.has_pending_changes() && self.apply_when.is_some() {
            self.apply_when = Some(ApplyWhen::Immediately);
        }
    }

    pub async fn sync(&mut self, core: &Core, events: &Sender<Event>) {
        let pending = core.has_pending_changes();
        if !pending || core.engine_info().is_none() {
            self.apply_when = None;
        } else if self.version != core.config_revision()
            && !matches!(self.apply_when, Some(ApplyWhen::Immediately))
        {
            self.apply_when = Some(ApplyWhen::Idle(Instant::now() + AUTO_APPLY_DELAY));
        }

        self.version = core.config_revision();
        if self.revision != core.revision() || self.pending != pending {
            self.revision = core.revision();
            self.pending = pending;
            let _ = events
                .send(Event::Profile(core.snapshot(), self.saved_edit, pending))
                .await;
        }
    }

    pub async fn source(
        &mut self,
        core: &Core,
        id: Option<Id>,
        source: Option<SubscriptionSource>,
        route: Option<DownloadRoute>,
        reply: Option<Reply<usize>>,
        events: &Sender<Event>,
    ) {
        if let Some(id) = id {
            if !self.sources.insert(id) {
                if let Some(tx) = reply {
                    let _ = tx.try_send(Err(AppError::key("backend.busy")));
                }
                return;
            }
            let _ = events.send(Event::SubscriptionUpdating(id)).await;
        }

        let request = core.subscription_request(id, source, route);
        let slots = self.slots.clone();
        let task = self.tasks.spawn(async move {
            let _permit = slots.acquire().await;
            Ok(Download::Source(request?.run().await?))
        });

        self.updates.insert(task.id(), Update::Source(id, reply));
    }

    pub async fn rule(
        &mut self,
        core: &Core,
        set: RuleSet,
        reply: Option<Reply<RuleResponse>>,
        events: &Sender<Event>,
    ) {
        if !self.rules.insert(set.id) {
            if let Some(tx) = reply {
                let _ = tx.try_send(Err(AppError::key("backend.busy")));
            }
            return;
        }

        if reply.is_none() {
            let _ = events.send(Event::RuleSetUpdated(set.clone(), None)).await;
        }

        let request = core.rule_request(set.clone());
        let slots = self.slots.clone();
        let task = self.tasks.spawn(async move {
            let _permit = slots.acquire().await;
            Ok(Download::Rule(request.run().await?))
        });

        self.updates.insert(task.id(), Update::Rule(set, reply));
    }

    fn retry_ready(&self, id: Id, interval: u32, now: i64) -> bool {
        let retry = i64::from(interval.clamp(1, 5)) * 60_000;
        self.failures
            .get(&id)
            .is_none_or(|last| now.saturating_sub(*last) >= retry)
    }

    fn record_result(&mut self, id: Id, success: bool) {
        if success {
            self.failures.remove(&id);
        } else {
            self.failures
                .insert(id, chrono::Utc::now().timestamp_millis());
        }
    }

    pub async fn due(&mut self, core: &Core, events: &Sender<Event>) {
        let now = chrono::Utc::now().timestamp_millis();
        for id in core.due_rule_sets(now) {
            if let Some(set) = core.profile().rule_sets.iter().find(|s| s.id == id)
                && self.retry_ready(id, set.update_interval_minutes, now)
            {
                self.rule(core, set.clone(), None, events).await;
            }
        }

        for id in core.due_subscriptions(now) {
            if let Some(source) = core.profile().subscriptions.iter().find(|s| s.id == id)
                && self.retry_ready(id, source.update_interval_minutes, now)
            {
                self.source(core, Some(id), None, None, None, events).await;
            }
        }

        let day = crate::state::today();
        if self.last_maintenance != Some(day) {
            self.last_maintenance = Some(day);
            if self.retention != 0 {
                let task = core.maintain_statistics(Some(self.cutoff()));
                let events = events.clone();
                tokio::spawn(async move {
                    if let Err(error) = async {
                        task.await??;
                        Ok::<_, AppError>(())
                    }
                    .await
                    {
                        let _ = events.send(Event::Error(error)).await;
                    }
                });
            }
        }
    }

    pub fn busy(&self) -> bool {
        !self.tasks.is_empty()
    }

    pub async fn next(&mut self) -> Option<Finished> {
        // Keep the request and reply outside the task so cancellation follows normal cleanup.
        let (task, result) = match self.tasks.join_next_with_id().await? {
            Ok(done) => done,
            Err(error) => (error.id(), Err(error.into())),
        };

        let update = self.updates.remove(&task).expect("registered update task");

        Some(match (update, result) {
            (Update::Source(id, reply), Ok(Download::Source(data))) => {
                Finished::Source(id, Ok(data), reply)
            }
            (Update::Source(id, reply), Err(error)) => Finished::Source(id, Err(error), reply),
            (Update::Rule(set, reply), Ok(Download::Rule(data))) => {
                Finished::Rule(set, Ok(data), reply)
            }
            (Update::Rule(set, reply), Err(error)) => Finished::Rule(set, Err(error), reply),
            _ => unreachable!("download must match the registered update"),
        })
    }

    pub async fn complete(&mut self, done: Finished, core: &mut Core, events: &Sender<Event>) {
        match done {
            Finished::Source(id, result, reply) => {
                let result = result.and_then(|download| {
                    core.commit_subscription(download)
                        .map(|(_, report)| report.diagnostics.len())
                        .map_err(error)
                });
                if let Some(id) = id {
                    self.sources.remove(&id);
                    self.record_result(id, result.is_ok());
                    let _ = events
                        .send(Event::SubscriptionUpdated(id, result.clone().map(|_| ())))
                        .await;
                }

                if let Some(tx) = reply {
                    let _ = tx.try_send(result);
                } else {
                    let issue = match result {
                        Err(e) => Some(e.context("error.subscription")),
                        Ok(n) if n > 0 => Some(AppError::batch("subscriptions.skipped", n, vec![])),
                        _ => None,
                    };
                    if let Some(issue) = issue {
                        let _ = events.send(Event::SubscriptionWarning(issue)).await;
                    }
                }
            }

            Finished::Rule(set, result, reply) => {
                self.rules.remove(&set.id);

                if let Some(tx) = reply {
                    let result =
                        result.and_then(|download| core.prepare_rule(download).map_err(error));
                    let _ = tx.try_send(result);
                } else {
                    let result =
                        result.and_then(|download| core.commit_rule(download).map_err(error));
                    self.record_result(set.id, result.is_ok());
                    let _ = events
                        .send(Event::RuleSetUpdated(
                            set,
                            Some(result.map(|(_, r)| r.updated_at_ms)),
                        ))
                        .await;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_updates_release_ids_notify_the_ui_and_allow_retry() {
        let root = tempfile::tempdir().unwrap();
        let mut core = Core::open(CoreOptions {
            data_dir: root.path().into(),
            sing_box: root.path().join("unused"),
        })
        .unwrap();

        let mut profile = Profile::default();
        let rule = RuleSet {
            id: 2,
            name: "test".into(),
            location: viabox_core::Location::Url("https://example.invalid/rule.srs".into()),
            update_interval_minutes: 60,
            updated_at_ms: None,
            headers: Default::default(),
            format: None,
        };
        profile.rule_sets.push(rule.clone());
        core.save_profile(profile).unwrap();

        let mut scheduler = Scheduler::new(&core, 0);
        scheduler.slots = Arc::new(tokio::sync::Semaphore::new(0));
        let (events, rx) = async_channel::unbounded();
        let (reply, response) = async_channel::bounded(1);

        scheduler
            .source(&core, Some(1), None, None, Some(reply), &events)
            .await;
        scheduler.due(&core, &events).await;
        assert!(matches!(rx.try_recv(), Ok(Event::SubscriptionUpdating(1))));
        assert!(matches!(rx.try_recv(), Ok(Event::RuleSetUpdated(_, None))));

        scheduler.tasks.abort_all();

        while let Some(done) = scheduler.next().await {
            scheduler.complete(done, &mut core, &events).await;
        }

        assert!(response.try_recv().unwrap().is_err());
        assert!(scheduler.sources.is_empty());
        assert!(scheduler.rules.is_empty());
        assert!(scheduler.updates.is_empty());
        assert_eq!(scheduler.failures.len(), 2);

        let results = [rx.try_recv().unwrap(), rx.try_recv().unwrap()];
        assert!(
            results
                .iter()
                .any(|event| matches!(event, Event::SubscriptionUpdated(1, Err(_))))
        );
        assert!(
            results
                .iter()
                .any(|event| matches!(event, Event::RuleSetUpdated(_, Some(Err(_)))))
        );

        scheduler.rule(&core, rule, None, &events).await;
        scheduler
            .source(&core, Some(1), None, None, None, &events)
            .await;
        assert_eq!(scheduler.tasks.len(), 2);
    }

    #[tokio::test]
    async fn failed_subscription_waits_for_retry_but_can_be_refreshed_manually() {
        let root = tempfile::tempdir().unwrap();
        let mut core = Core::open(CoreOptions {
            data_dir: root.path().into(),
            sing_box: "unused".into(),
        })
        .unwrap();
        let mut profile = core.profile().clone();
        let source = root.path().join("source.txt");
        profile.subscriptions.push(SubscriptionSource {
            id: 1,
            name: "test".into(),
            location: viabox_core::Location::File(source.clone()),
            update_interval_minutes: 60,
            download_route: DownloadRoute::Direct,
            headers: Default::default(),
            updated_at_ms: None,
            usage: None,
            file_name: None,
            nodes: Vec::new(),
            custom_order: false,
        });
        core.save_profile(profile).unwrap();
        let mut scheduler = Scheduler::new(&core, 0);
        let (events, _rx) = async_channel::unbounded();
        scheduler.due(&core, &events).await;
        let done = scheduler.next().await.unwrap();
        scheduler.complete(done, &mut core, &events).await;
        let failed = scheduler.failures[&1];
        assert!(!scheduler.retry_ready(1, 60, failed + 299_999));
        assert!(scheduler.retry_ready(1, 60, failed + 300_000));
        scheduler.due(&core, &events).await;
        assert!(!scheduler.busy());

        fs::write(source, "trojan://test@one.example#One").unwrap();
        scheduler
            .source(&core, Some(1), None, None, None, &events)
            .await;
        let done = scheduler.next().await.unwrap();
        scheduler.complete(done, &mut core, &events).await;
        assert!(scheduler.failures.is_empty());
        assert!(core.profile().subscriptions[0].updated_at_ms.is_some());
    }
}
