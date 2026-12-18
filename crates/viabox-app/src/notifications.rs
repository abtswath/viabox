use crate::{
    error::AppError,
    state::{Level, logs},
};
use gpui_kit::{
    AnyWindowHandle, App, AsyncApp,
    component::{WindowExt, notification::Notification as Toast},
};

pub(crate) trait Channel<M> {
    fn send(&self, message: &M);
}

pub(crate) trait Notification {
    type Message;

    fn via(&self) -> &[&dyn Channel<Self::Message>];
    fn to_message(&self) -> Self::Message;
}

#[derive(Default)]
pub(crate) struct Notifications;

impl Notifications {
    const fn new() -> Self {
        Self
    }

    pub(crate) fn notify(&self, notification: impl Notification) {
        let channels = notification.via();
        if channels.is_empty() {
            return;
        }

        let message = notification.to_message();
        for channel in channels {
            channel.send(&message);
        }
    }
}

pub(crate) static NOTIFICATIONS: Notifications = Notifications::new();

pub(crate) struct DesktopMessage {
    app: AsyncApp,
    window: Option<AnyWindowHandle>,
    summary: String,
    diagnostic: Option<String>,
}

impl DesktopMessage {
    fn error(cx: &App, window: Option<AnyWindowHandle>, error: &AppError) -> Self {
        Self {
            app: cx.to_async(),
            window,
            summary: error.to_string(),
            diagnostic: Some(error.diagnostic()),
        }
    }
}

pub(crate) struct Validation<'a> {
    pub cx: &'a App,
    pub window: AnyWindowHandle,
    pub text: String,
}

impl Notification for Validation<'_> {
    type Message = DesktopMessage;

    fn via(&self) -> &[&dyn Channel<DesktopMessage>] {
        &[&InAppChannel::Error]
    }

    fn to_message(&self) -> DesktopMessage {
        DesktopMessage {
            app: self.cx.to_async(),
            window: Some(self.window),
            summary: self.text.clone(),
            diagnostic: None,
        }
    }
}

pub(crate) struct Completed<'a> {
    pub cx: &'a App,
    pub window: Option<AnyWindowHandle>,
    pub text: &'static str,
}

impl Notification for Completed<'_> {
    type Message = DesktopMessage;

    fn via(&self) -> &[&dyn Channel<DesktopMessage>] {
        &[&LogChannel(Level::Info), &InAppChannel::Success]
    }

    fn to_message(&self) -> DesktopMessage {
        DesktopMessage {
            app: self.cx.to_async(),
            window: self.window,
            summary: self.text.into(),
            diagnostic: None,
        }
    }
}

pub(crate) struct Failure<'a> {
    pub cx: &'a App,
    pub window: Option<AnyWindowHandle>,
    pub error: AppError,
}

impl Notification for Failure<'_> {
    type Message = DesktopMessage;

    fn via(&self) -> &[&dyn Channel<DesktopMessage>] {
        &[&LogChannel(Level::Error), &InAppChannel::Error]
    }

    fn to_message(&self) -> DesktopMessage {
        DesktopMessage::error(self.cx, self.window, &self.error)
    }
}

pub(crate) struct SubscriptionWarning<'a> {
    pub cx: &'a App,
    pub window: Option<AnyWindowHandle>,
    pub error: AppError,
}

impl Notification for SubscriptionWarning<'_> {
    type Message = DesktopMessage;

    fn via(&self) -> &[&dyn Channel<DesktopMessage>] {
        &[&LogChannel(Level::Warn), &InAppChannel::Warning]
    }

    fn to_message(&self) -> DesktopMessage {
        DesktopMessage::error(self.cx, self.window, &self.error)
    }
}

pub(crate) struct EngineFailure<'a> {
    cx: &'a App,
    active: Option<AnyWindowHandle>,
    error: AppError,
}

impl<'a> EngineFailure<'a> {
    pub fn new(cx: &'a mut App, error: AppError) -> Self {
        let active = cx.active_window().filter(|handle| {
            handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false)
        });

        Self { cx, active, error }
    }

    fn channels(focused: bool) -> &'static [&'static dyn Channel<DesktopMessage>] {
        if focused {
            &[&LogChannel(Level::Error), &InAppChannel::Error]
        } else {
            &[&LogChannel(Level::Error), &SystemChannel]
        }
    }
}

impl Notification for EngineFailure<'_> {
    type Message = DesktopMessage;

    fn via(&self) -> &[&dyn Channel<DesktopMessage>] {
        Self::channels(self.active.is_some())
    }

    fn to_message(&self) -> DesktopMessage {
        DesktopMessage::error(self.cx, self.active, &self.error)
    }
}

struct LogChannel(Level);
struct SystemChannel;

enum InAppChannel {
    Success,
    Warning,
    Error,
}

impl Channel<DesktopMessage> for LogChannel {
    fn send(&self, message: &DesktopMessage) {
        let cx = &message.app;
        let text = message
            .diagnostic
            .as_ref()
            .unwrap_or(&message.summary)
            .clone();
        let level = self.0;
        cx.spawn(async move |cx| {
            cx.update(|cx| {
                logs(cx).update(cx, |state, cx| {
                    state.log(false, level, text);
                    cx.notify();
                })
            });
        })
        .detach();
    }
}

impl Channel<DesktopMessage> for InAppChannel {
    fn send(&self, message: &DesktopMessage) {
        let cx = &message.app;
        let toast = match self {
            Self::Error => Toast::error(message.summary.clone()),
            Self::Warning => Toast::warning(message.summary.clone()),
            Self::Success => Toast::success(message.summary.clone()),
        };
        let handle = message.window;
        cx.spawn(async move |cx| {
            cx.update(|cx| {
                if let Some(handle) = handle.or_else(|| cx.active_window()) {
                    let _ = handle.update(cx, |_, window, cx| {
                        window.push_notification(toast.autohide(true), cx);
                    });
                }
            });
        })
        .detach();
    }
}

impl Channel<DesktopMessage> for SystemChannel {
    fn send(&self, message: &DesktopMessage) {
        let cx = &message.app;
        let summary = message.summary.clone();
        #[cfg(windows)]
        cx.spawn(async move |cx| {
            if !cx.update(|cx| crate::tray::notify(cx, &summary)) {
                eprintln!("ViaBox could not send a desktop notification");
            }
        })
        .detach();

        #[cfg(target_os = "linux")]
        cx.background_executor()
            .spawn(async move {
                if let Err(error) = crate::linux_tray::notify(&summary).await {
                    eprintln!("ViaBox desktop notification: {error}");
                }
            })
            .detach();
    }
}

#[cfg(test)]
mod dispatch_tests {
    use super::{Channel, Notification, Notifications};

    use std::cell::{Cell, RefCell};

    struct Log;
    struct Alert;
    struct Routine<'a>(&'a Cell<usize>);
    struct Failure<'a> {
        calls: &'a Cell<usize>,
        output: &'a RefCell<Vec<&'static str>>,
    }

    impl Channel<&Cell<usize>> for Log {
        fn send(&self, message: &&Cell<usize>) {
            message.set(message.get() + 1);
        }
    }

    type Output<'a> = &'a RefCell<Vec<&'static str>>;

    impl Channel<Output<'_>> for Log {
        fn send(&self, message: &Output) {
            message.borrow_mut().push("log");
        }
    }

    impl Channel<Output<'_>> for Alert {
        fn send(&self, message: &Output) {
            message.borrow_mut().push("alert");
        }
    }

    impl<'a> Notification for Routine<'a> {
        type Message = &'a Cell<usize>;

        fn via(&self) -> &[&dyn Channel<Self::Message>] {
            &[&Log]
        }

        fn to_message(&self) -> Self::Message {
            self.0
        }
    }

    impl<'a> Notification for Failure<'a> {
        type Message = Output<'a>;

        fn via(&self) -> &[&dyn Channel<Self::Message>] {
            &[&Log, &Alert]
        }

        fn to_message(&self) -> Self::Message {
            self.calls.set(self.calls.get() + 1);
            self.output
        }
    }

    #[test]
    fn each_message_selects_its_own_channels() {
        let notifications = Notifications::new();
        let count = Cell::new(0);
        let output = RefCell::new(Vec::new());

        let calls = Cell::new(0);
        notifications.notify(Routine(&count));
        notifications.notify(Failure {
            calls: &calls,
            output: &output,
        });

        assert_eq!(count.get(), 1);
        assert_eq!(calls.get(), 1);
        assert_eq!(*output.borrow(), ["log", "alert"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_failures_always_log_and_send_one_alert() {
        assert_eq!(EngineFailure::channels(true).len(), 2);
        assert_eq!(EngineFailure::channels(false).len(), 2);
    }
}
