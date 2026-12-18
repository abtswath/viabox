use super::*;

impl Default for Level {
    fn default() -> Self {
        Self::Info
    }
}

impl From<core::LogLevel> for Level {
    fn from(level: core::LogLevel) -> Self {
        match level {
            core::LogLevel::Debug | core::LogLevel::Trace => Self::Debug,
            core::LogLevel::Info => Self::Info,
            core::LogLevel::Warn => Self::Warn,
            core::LogLevel::Error => Self::Error,
        }
    }
}

impl LogState {
    pub fn log(&mut self, engine: bool, level: Level, text: impl Into<String>) {
        if level < self.level {
            return;
        }
        if self.logs.len() == 500 {
            self.logs.pop_front();
        }
        self.log_sequence += 1;
        let entry = LogEntry {
            id: self.log_sequence,
            time: Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
            engine,
            level,
            text: crate::error::redact(&text.into()),
        };

        if let Some(file) = &self.file {
            let _ = file.try_send(crate::backend::file_logs::Record::Line(entry.clone()));
        }

        self.logs.push_back(entry);
    }

    pub(crate) fn receive_logs(&mut self, logs: Log) {
        if logs.reset {
            self.logs.retain(|log| !log.engine);
        }
        for message in logs.messages {
            let level = match message.level() {
                LogLevel::Panic | LogLevel::Fatal | LogLevel::Error => Level::Error,
                LogLevel::Warn => Level::Warn,
                LogLevel::Info => Level::Info,
                LogLevel::Debug | LogLevel::Trace => Level::Debug,
            };
            self.log(true, level, api_log_text(&message.message));
        }
    }
}

fn api_log_text(message: &str) -> String {
    static ANSI: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:\x1B\[|\u{009B})[0-?]*[ -/]*[@-~]").expect("valid ANSI pattern")
    });
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:PANIC|FATAL|ERROR|WARN|INFO|DEBUG|TRACE)\[\d+\][ \t]+")
            .expect("valid sing-box log prefix pattern")
    });
    let message = ANSI.replace_all(message, "");
    PREFIX.replace(&message, "").into_owned()
}

#[cfg(test)]
#[test]
fn api_log_text_preserves_the_message_without_terminal_formatting() {
    assert_eq!(
        api_log_text("\x1b[36mINFO\x1b[0m[0000] inbound/mixed: \x1b[1;32mstarted\x1b[0m"),
        "inbound/mixed: started"
    );
    assert_eq!(
        api_log_text("\x1b[31mERROR\x1b[0m[0025] 连接失败 [目标]"),
        "连接失败 [目标]"
    );
    assert_eq!(api_log_text("service started"), "service started");
}
