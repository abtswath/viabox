use super::*;
use crate::state::LogEntry;
use chrono::NaiveDate;
use std::{fs::File, io};

pub(crate) enum Record {
    Configure(Option<usize>),
    Line(LogEntry),
}

pub(super) async fn run(dir: PathBuf, queue: Receiver<Record>, events: Sender<Event>) {
    // Allocate a blocking worker only after the user enables file logging.
    let Ok(first) = queue.recv().await else {
        return;
    };

    let result = tokio::task::spawn_blocking(move || {
        let mut writer = Writer::new(dir);
        let records =
            std::iter::once(first).chain(std::iter::from_fn(|| queue.recv_blocking().ok()));
        for record in records {
            if let Err(error) = writer.record(record) {
                writer.limit = None;
                writer.current = None;
                let failure = AppError::from(error).context("error.file_log");
                if events.send_blocking(Event::Error(failure)).is_err() {
                    break;
                }
            }
        }
    })
    .await;

    if let Err(error) = result {
        eprintln!("ViaBox log writer: {error}");
    }
}

struct Writer {
    dir: PathBuf,
    limit: Option<usize>,
    current: Option<(String, File)>,
}

impl Writer {
    fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            limit: None,
            current: None,
        }
    }

    fn record(&mut self, record: Record) -> io::Result<()> {
        let entry = match record {
            Record::Configure(limit) => {
                self.current = None;
                self.limit = limit;
                if let Some(limit) = limit {
                    fs::create_dir_all(&self.dir)?;
                    self.prune(limit)?;
                }

                return Ok(());
            }
            Record::Line(entry) => entry,
        };

        let Some(limit) = self.limit else {
            return Ok(());
        };

        let day = entry
            .time
            .get(..10)
            .filter(|value| NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid log timestamp"))?;
        if self.current.as_ref().is_none_or(|(date, _)| date != day) {
            let path = self.dir.join(format!("viabox-{day}.log"));
            if path.is_symlink() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "invalid log path",
                ));
            }

            let mut options = File::options();
            options.create(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }

            self.current = Some((day.to_owned(), options.open(path)?));
            self.prune(limit)?;
        }

        let (_, file) = self.current.as_mut().unwrap();
        let source = if entry.engine { "sing-box" } else { "ViaBox" };
        let line = format!(
            "{} [{}] [{source}] {}\n",
            entry.time,
            entry.level.name(),
            entry.text
        );
        file.write_all(line.as_bytes())
    }

    fn prune(&self, limit: usize) -> io::Result<()> {
        if limit == 0 {
            return Ok(());
        }

        let mut files = Vec::new();
        for entry in fs::read_dir(&self.dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(day) = name
                .to_str()
                .and_then(|name| name.strip_prefix("viabox-"))
                .and_then(|name| name.strip_suffix(".log"))
            else {
                continue;
            };

            if day.len() == 10
                && NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok()
                && entry.file_type()?.is_file()
                && self
                    .current
                    .as_ref()
                    .is_none_or(|(current, _)| current != day)
            {
                files.push(entry.path());
            }
        }

        files.sort();
        let keep = limit.saturating_sub(usize::from(self.current.is_some()));
        for path in files.iter().take(files.len().saturating_sub(keep)) {
            fs::remove_file(path)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{Level, LogState};

    fn line(day: &str, text: &str) -> Record {
        Record::Line(LogEntry {
            id: 1,
            time: format!("{day} 14:00:00.000"),
            engine: false,
            level: Level::Error,
            text: text.into(),
        })
    }

    #[test]
    fn zero_limit_preserves_existing_files_and_keeps_writing_daily_logs() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path();
        fs::write(dir.join("viabox-2026-12-15.log"), "old").unwrap();
        let mut writer = Writer::new(dir.to_owned());
        writer.record(Record::Configure(Some(0))).unwrap();
        writer.record(line("2026-12-16", "first")).unwrap();
        writer.record(line("2026-12-17", "second")).unwrap();

        assert!(dir.join("viabox-2026-12-15.log").exists());
        assert!(dir.join("viabox-2026-12-16.log").exists());
        assert!(
            fs::read_to_string(dir.join("viabox-2026-12-17.log"))
                .unwrap()
                .contains("second")
        );

        writer.record(Record::Configure(Some(1))).unwrap();
        assert_eq!(fs::read_dir(dir).unwrap().count(), 1);
        assert!(dir.join("viabox-2026-12-17.log").exists());
    }

    #[test]
    fn daily_logs_append_across_restarts_and_prune_only_managed_files() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("logs");
        let mut writer = Writer::new(dir.clone());
        writer.record(line("2026-12-15", "disabled")).unwrap();
        assert!(!dir.exists());

        writer.record(Record::Configure(Some(2))).unwrap();
        fs::write(dir.join("viabox-notes.log"), "keep").unwrap();
        writer.record(line("2026-12-15", "first")).unwrap();
        writer.record(line("2026-12-16", "second")).unwrap();
        writer.record(line("2026-12-17", "failed")).unwrap();
        assert!(!dir.join("viabox-2026-12-15.log").exists());
        assert!(dir.join("viabox-2026-12-16.log").exists());
        drop(writer);

        let mut writer = Writer::new(dir.clone());
        writer.record(Record::Configure(Some(1))).unwrap();
        assert!(!dir.join("viabox-2026-12-16.log").exists());
        assert!(dir.join("viabox-notes.log").exists());
        writer.record(line("2026-12-17", "retry")).unwrap();
        writer.record(Record::Configure(None)).unwrap();
        writer.record(line("2026-12-17", "disabled")).unwrap();

        let log = fs::read_to_string(dir.join("viabox-2026-12-17.log")).unwrap();
        assert!(log.contains("failed"));
        assert!(log.contains("retry"));
        assert!(!log.contains("disabled"));
    }

    #[tokio::test]
    async fn shutdown_drains_filtered_and_redacted_logs() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("logs");
        let (tx, queue) = async_channel::unbounded();
        let (events, errors) = async_channel::bounded(1);
        let mut state = LogState::default();
        tx.try_send(Record::Configure(Some(1))).unwrap();
        state.file = Some(tx.clone());
        state.log(false, Level::Debug, "filtered");
        state.log(
            false,
            Level::Error,
            "startup failed https://user:pass@example.invalid/private",
        );
        state.log(true, Level::Warn, "Authorization: Bearer token123");
        state.log(true, Level::Error, "password=secret123");
        tx.close();

        run(dir.clone(), queue, events).await;
        assert!(errors.is_empty());
        let path = fs::read_dir(dir).unwrap().next().unwrap().unwrap().path();
        let log = fs::read_to_string(path).unwrap();
        assert!(log.contains("startup failed"));
        assert!(log.contains("sing-box"));
        for secret in ["filtered", "user:pass", "private", "token123", "secret123"] {
            assert!(!log.contains(secret));
        }
    }
}
