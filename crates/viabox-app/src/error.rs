use std::{fmt, io, sync::LazyLock};

use regex::Regex;
use rust_i18n::t;
use viabox_core::{
    ConfigError, CoreError, DownloadError, Recovery, SubscriptionError,
    sing_box::{ApiCode, ApiError, EngineError},
};

use crate::i18n::tr;

#[derive(Clone, Debug)]
enum Message {
    Key(&'static str),
    Port(u16),
    Http(u16),
    Json(usize, usize),
    Exit(i32),
    StartFailed(Box<Message>),
    Count(&'static str, usize),
    Apply(Box<Message>, &'static str),
    Context(&'static str, Box<Message>),
}

impl Message {
    fn render(&self) -> String {
        match self {
            Self::Key(key) => tr(key).to_owned(),
            Self::Port(port) => t!("error.port", port = port).into_owned(),
            Self::Http(status) => t!("error.http", status = status).into_owned(),
            Self::Json(line, column) => t!("error.json", line = line, column = column).into_owned(),
            Self::Exit(code) => t!("backend.exit_code", code = code).into_owned(),
            Self::StartFailed(reason) => t!(
                "error.context",
                action = tr("backend.start_failed"),
                reason = reason.render()
            )
            .into_owned(),
            Self::Count(key, count) => t!(*key, count = count).into_owned(),
            Self::Apply(reason, key) => t!(*key, reason = reason.render()).into_owned(),
            Self::Context(action, reason) => t!(
                "error.context",
                action = tr(action),
                reason = reason.render()
            )
            .into_owned(),
        }
    }

    fn core(error: &CoreError) -> Self {
        let key = match error {
            CoreError::Io(error) => return Self::io(error),
            CoreError::Json(error) => return Self::Json(error.line(), error.column()),
            CoreError::Api(error) => return Self::rpc(error),
            CoreError::Statistics(_) => "error.stats",
            CoreError::Profile(_) => "error.profile",
            CoreError::NoTestNodes => "nodes.none",
            CoreError::Stopped => "error.offline",
            CoreError::AlreadyRunning => "error.running",
            CoreError::AutomaticStrategyGroup => "backend.automatic",
            CoreError::StrategyConfigNotApplied => "backend.apply_first",
            CoreError::Apply {
                application,
                recovery,
            } => {
                let cause = Self::core(application);
                let key = match recovery {
                    Recovery::Restored => "error.restored",
                    Recovery::Failed(_) => "error.recovery_failed",
                    Recovery::None => return cause,
                };
                return Self::Apply(Box::new(cause), key);
            }
            CoreError::Config(error) => match error {
                ConfigError::ApiPort => "settings.invalid_port",
                ConfigError::PortConflict => "settings.port_conflict",
                ConfigError::Mixed => "error.mixed",
                ConfigError::JsonObject => "settings.json_object",
                ConfigError::Tun => "error.tun",
                ConfigError::Profile(_) => "error.profile",
                ConfigError::TestUrl(_) => "error.url",
                ConfigError::Groups(_) => "error.groups",
                ConfigError::Nodes(_) => "error.nodes",
                ConfigError::Dns(_) => "error.dns",
                ConfigError::Routing(_) => "error.routing",
            },
            CoreError::Engine(error) => match error {
                EngineError::ApiPort { port, .. } => return Self::Port(*port),
                #[cfg(target_os = "linux")]
                EngineError::TunPermission(_) => "error.linux_tun",
                #[cfg(target_os = "linux")]
                EngineError::AppImageAuthorization(_) => "error.appimage_tun",
                EngineError::Firewall(_) => "error.firewall",
                EngineError::Rpc(error) => return Self::rpc(error),
                EngineError::Io(error) => return Self::io(error),
                EngineError::Json(error) => return Self::Json(error.line(), error.column()),
                EngineError::Config(_)
                | EngineError::Process {
                    operation: "check", ..
                } => "error.engine_config",
                EngineError::Process { .. } => "error.engine",
                EngineError::Timeout(_) => "error.engine_timeout",
            },
            CoreError::Download(error) => return Self::download(error),
        };
        Self::Key(key)
    }

    fn download(error: &DownloadError) -> Self {
        Self::Key(match error {
            DownloadError::Timeout => "error.timeout",
            DownloadError::Status(status) => return Self::Http(*status),
            DownloadError::Headers => "error.header",
            DownloadError::TooLarge => "error.size",
            DownloadError::File(error) => return Self::io(error),
            DownloadError::Invalid(_) => "error.invalid_data",
            DownloadError::Request(_) => "error.network",
            DownloadError::Url => "error.url",
            DownloadError::Empty => "error.empty",
            DownloadError::NoNodes(_) => "error.no_nodes",
            DownloadError::Subscription(error) => match error {
                SubscriptionError::Json => "error.subscription_json",
                SubscriptionError::Yaml => "error.subscription_yaml",
                SubscriptionError::UnknownFormat => "error.subscription_format",
            },
        })
    }

    fn io(error: &io::Error) -> Self {
        Self::Key(match error.kind() {
            io::ErrorKind::NotFound => "error.not_found",
            io::ErrorKind::PermissionDenied => "error.permission",
            io::ErrorKind::AddrInUse => "error.busy",
            io::ErrorKind::TimedOut => "error.timeout",
            io::ErrorKind::ConnectionRefused
            | io::ErrorKind::ConnectionReset
            | io::ErrorKind::NotConnected => "error.network",
            _ => "error.file",
        })
    }

    fn rpc(error: &ApiError) -> Self {
        Self::Key(match error.code() {
            ApiCode::Unauthenticated | ApiCode::PermissionDenied => "error.api_auth",
            ApiCode::DeadlineExceeded => "error.engine_timeout",
            _ => "error.api",
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct AppError {
    message: Message,
    detail: String,
}

impl AppError {
    fn new(message: Message, detail: impl fmt::Display) -> Self {
        Self {
            message,
            detail: redact(&detail.to_string()),
        }
    }

    pub fn key(key: &'static str) -> Self {
        Self::new(Message::Key(key), "")
    }

    pub fn cause(key: &'static str, detail: impl fmt::Display) -> Self {
        Self::new(Message::Key(key), detail)
    }

    pub fn proxy(error: CoreError) -> Self {
        #[cfg(target_os = "linux")]
        if let CoreError::Io(source) = &error
            && source.kind() == io::ErrorKind::Unsupported
        {
            return Self::cause("error.linux_proxy", error);
        }

        Self::from(error)
    }

    pub fn context(mut self, action: &'static str) -> Self {
        self.message = Message::Context(action, Box::new(self.message));
        self
    }

    pub fn exit(code: Option<i32>, detail: Option<&str>) -> Self {
        Self::new(
            code.map(Message::Exit)
                .unwrap_or(Message::Key("backend.unexpected_exit")),
            detail.unwrap_or_default(),
        )
    }

    pub fn start_failed(mut self) -> Self {
        self.message = Message::StartFailed(Box::new(self.message));
        self
    }

    pub fn is_start_failure(&self) -> bool {
        matches!(self.message, Message::StartFailed(_))
    }

    pub fn batch(key: &'static str, count: usize, details: Vec<String>) -> Self {
        Self::new(Message::Count(key, count), details.join("\n"))
    }

    pub fn diagnostic(&self) -> String {
        if self.detail.is_empty() {
            self.to_string()
        } else {
            format!("{} · {}", self, self.detail)
        }
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message.render())
    }
}

impl From<CoreError> for AppError {
    fn from(error: CoreError) -> Self {
        Self::new(Message::core(&error), error)
    }
}

impl From<DownloadError> for AppError {
    fn from(error: DownloadError) -> Self {
        Self::new(Message::download(&error), error)
    }
}

impl From<ApiError> for AppError {
    fn from(error: ApiError) -> Self {
        Self::new(Message::rpc(&error), error)
    }
}

impl From<io::Error> for AppError {
    fn from(error: io::Error) -> Self {
        Self::new(Message::io(&error), error)
    }
}

impl From<tempfile::PersistError> for AppError {
    fn from(error: tempfile::PersistError) -> Self {
        error.error.into()
    }
}

impl From<serde_json::Error> for AppError {
    fn from(error: serde_json::Error) -> Self {
        Self::new(Message::Json(error.line(), error.column()), error)
    }
}

impl From<tokio::task::JoinError> for AppError {
    fn from(error: tokio::task::JoinError) -> Self {
        Self::cause("error.task", error)
    }
}

pub(crate) fn redact(text: &str) -> String {
    static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b(?:authorization|proxy-authorization|cookie|set-cookie|password|passwd|username|(?:api[_-]?)?secret|api[_-]?key|(?:refresh[_-]?)?token|uuid|private[_-]?key|access[_-]?token)["']?\s*[:=]|\b(?:bearer|basic)\s+\S+|\b[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\b"#).unwrap()
    });
    static URL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)\b[a-z][a-z0-9+.-]*(?:://|:\\/\\/|%3a%2f%2f)[^\s"']+"#).unwrap()
    });
    text.lines()
        .map(|line| {
            if SECRETS.is_match(line) {
                "[redacted]".to_owned()
            } else {
                URL.replace_all(line, "[url]").into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encoded_urls_and_unlabelled_credentials_are_redacted() {
        for value in [
            r"https:\/\/example.invalid\/private",
            "https%3A%2F%2Fexample.invalid%2Fprivate",
            "Basic abc123==",
            "12345678-1234-1234-1234-123456789abc",
        ] {
            assert!(matches!(redact(value).as_str(), "[redacted]" | "[url]"));
        }
    }

    #[test]
    fn diagnostics_hide_credentials_and_toasts_do_not_show_raw_errors() {
        let error = AppError::from(CoreError::Profile(
            "unknown field at https://user:pass@host/path?foo=abc\nAuthorization: Bearer token1\napi_secret=token2\n\"password\": \"token3\"".into()
        ));
        assert_eq!(error.to_string(), tr("error.profile"));
        let log = error.diagnostic();
        assert!(log.contains("unknown field"));
        for private in ["user:pass", "abc", "token1", "token2", "token3"] {
            assert!(!log.contains(private));
        }
    }

    #[test]
    fn translated_messages_preserve_safe_parameters_and_recovery() {
        let error = AppError::from(CoreError::Apply {
            application: Box::new(CoreError::Download(DownloadError::Status(403))),
            recovery: Recovery::Restored,
        });
        let reason = t!("error.http", status = 403);
        assert_eq!(error.to_string(), t!("error.restored", reason = reason));
        assert!(error.to_string().contains("403"));
        assert!(
            AppError::batch("subscriptions.skipped", 7, vec![])
                .to_string()
                .contains('7')
        );
        assert_eq!(
            AppError::from(io::Error::from(io::ErrorKind::PermissionDenied)).to_string(),
            tr("error.permission")
        );
    }
}

pub(crate) fn edit_message(issue: viabox_core::EditError) -> String {
    use crate::i18n::tr;
    use viabox_core::{EditError::*, Reference};
    match issue {
        Key(key) => tr(key).into(),
        Kind(kind) => rust_i18n::t!("routing.unsupported_kind", kind = kind).into_owned(),
        Missing(pattern) => rust_i18n::t!("routing.set_missing", pattern = pattern).into_owned(),
        Rule(index, error) => rust_i18n::t!(
            "routing.rule_error",
            index = index,
            error = edit_message(*error)
        )
        .into_owned(),
        Item(index, error) => rust_i18n::t!(
            "routing.item_error",
            index = index,
            error = edit_message(*error)
        )
        .into_owned(),
        Condition(index, error) => rust_i18n::t!(
            "routing.condition_error",
            index = index,
            error = edit_message(*error)
        )
        .into_owned(),
        Cycle(name) => rust_i18n::t!("session.cycle", name = name).into_owned(),
        Referenced(items) => {
            let items = items
                .into_iter()
                .map(|v| match v {
                    Reference::Fallback => tr("session.default_outbound").to_owned(),
                    Reference::Global => tr("session.global_proxy").to_owned(),
                    Reference::Rule(name) => {
                        rust_i18n::t!("session.rule", name = name).into_owned()
                    }
                    Reference::Group(name) => {
                        rust_i18n::t!("session.group", name = name).into_owned()
                    }
                })
                .collect::<Vec<_>>()
                .join(tr("common.separator"));
            rust_i18n::t!("session.references", items = items).into_owned()
        }
    }
}
