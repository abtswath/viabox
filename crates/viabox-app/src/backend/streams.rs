use super::*;

fn latest(tasks: &mut JoinSet<()>, events: &Sender<Event>) -> Sender<Event> {
    let (tx, rx) = async_channel::bounded(1);
    let events = events.clone();
    tasks.spawn(async move {
        while let Ok(event) = rx.recv().await {
            if events.send(event).await.is_err() {
                break;
            }
        }
    });
    tx
}

pub(super) fn subscribe(
    tasks: &mut JoinSet<()>,
    log_stream: Option<&mut JoinSet<()>>,
    api: ApiClient,
    connections: Option<watch::Receiver<ConnectionView>>,
    events: Sender<Event>,
    streams: Streams,
    epoch: String,
) {
    if streams.connections
        && let Some(mut view) = connections
    {
        let send = latest(tasks, &events);
        let epoch = epoch.clone();
        tasks.spawn(async move {
            loop {
                let event = Event::Connections(view.borrow_and_update().clone());
                let _ = send.force_send(Event::Live(epoch.clone(), streams, Box::new(event)));
                if view.changed().await.is_err() {
                    break;
                }
            }
        });
    }

    let feed = Feed {
        epoch,
        streams,
        events,
        api,
    };
    if streams.status {
        feed.follow(
            tasks,
            true,
            |client| async move { client.status(Duration::from_secs(1)).await },
            Event::Status,
        );
    }

    if streams.groups {
        feed.follow(
            tasks,
            true,
            |client| async move { client.groups().await },
            Event::Groups,
        );
    }

    if streams.outbounds {
        feed.follow(
            tasks,
            true,
            |client| async move { client.outbounds().await },
            Event::Outbounds,
        );
    }

    if streams.wants_logs()
        && let Some(log_stream) = log_stream
    {
        feed.follow(
            log_stream,
            false,
            |client| async move { client.logs().await },
            Event::Logs,
        );
    }
}

#[derive(Clone)]
struct Feed {
    api: ApiClient,
    events: Sender<Event>,
    epoch: String,
    streams: Streams,
}

impl Feed {
    fn live(&self, event: Event) -> Event {
        Event::Live(self.epoch.clone(), self.streams, Box::new(event))
    }

    fn follow<T, F>(
        &self,
        tasks: &mut JoinSet<()>,
        latest_only: bool,
        open: impl Fn(ApiClient) -> F + Send + 'static,
        wrap: fn(T) -> Event,
    ) where
        T: Send + 'static,
        F: Future<Output = std::result::Result<sing_box::ApiStream<T>, sing_box::ApiError>>
            + Send
            + 'static,
    {
        let feed = self.clone();
        let snapshots = latest_only.then(|| latest(tasks, &feed.events));
        tasks.spawn(async move {
            let mut retry = 1;
            loop {
                let opening = open(feed.api.clone());
                if let Ok(Ok(mut stream)) = timeout(Duration::from_secs(6), opening).await {
                    while let Ok(Some(item)) = stream.message().await {
                        retry = 1;
                        let event = feed.live(wrap(item));
                        if let Some(tx) = &snapshots {
                            if tx.force_send(event).is_err() {
                                return;
                            }
                        } else if feed.events.send(event).await.is_err() {
                            return;
                        }
                    }
                }
                tokio::time::sleep(Duration::from_secs(retry)).await;
                retry = (retry * 2).min(30);
            }
        });
    }
}
