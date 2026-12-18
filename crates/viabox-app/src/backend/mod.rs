use crate::error::AppError;
use crate::notifications::{Completed, EngineFailure, Failure, NOTIFICATIONS, SubscriptionWarning};
use std::{
    collections::HashMap,
    env, fs,
    future::Future,
    io::Write,
    path::{Path, PathBuf},
    pin::Pin,
    thread::{self, JoinHandle},
    time::Duration,
};

use async_channel::{Receiver, Sender};
use gpui_kit::{AnyWindowHandle, App, Global, Window};
use tokio::{
    sync::watch,
    task::JoinSet,
    time::{Instant, interval, sleep_until, timeout},
};
use viabox_core::{
    ConnectionView, Core, CoreError, CoreOptions, DownloadRoute, EnginePermissions, GroupMember,
    Id, Profile, SystemProxyState, TunSettings,
    sing_box::{self, ApiClient, Groups, Log, OutboundList, Status},
};

use crate::state::{
    DesktopPreferences, EngineStatus, OutboundMode, ProfileState, RuleSetDownload,
    SubscriptionUpdate, group_member, model,
};

pub(crate) type Result<T> = std::result::Result<T, AppError>;
type Pending<T> = Pin<Box<dyn Future<Output = Result<T>>>>;

mod commands;
pub(crate) mod file_logs;
mod scheduler;
mod streams;
use crate::state::{connections, desktop, logs, runtime};
pub(crate) use commands::*;
use commands::{Command, request};
use scheduler::Scheduler;
use std::sync::Arc;
use streams::subscribe;
const AUTO_APPLY_DELAY: Duration = Duration::from_secs(3);

#[derive(Clone, Copy)]
enum ApplyWhen {
    Idle(Instant),
    Immediately,
}

mod events;
use events::{Event, receive_event};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Streams {
    generation: u64,
    status: bool,
    connections: bool,
    groups: bool,
    outbounds: bool,
    logs: bool,
    file_logging: bool,
}

impl Streams {
    fn switch(&mut self, route: Option<&str>) -> bool {
        let mut next = Self::for_route(route);
        next.file_logging = self.file_logging;
        next.generation = self.generation;
        if *self == next {
            return false;
        }
        next.generation = self.generation.wrapping_add(1);
        *self = next;
        true
    }

    fn any(self) -> bool {
        self.status || self.connections || self.groups || self.outbounds || self.wants_logs()
    }

    fn wants_logs(self) -> bool {
        self.logs || self.file_logging
    }

    fn for_route(route: Option<&str>) -> Self {
        let dashboard = matches!(route, Some("/" | "dashboard"));
        let connections = dashboard || route == Some("/connections");
        let strategies = dashboard || route == Some("/strategies");
        Self {
            generation: 0,
            status: connections,
            connections,
            groups: strategies,
            outbounds: strategies
                || route.is_some_and(|path| crate::router::is_active(path, "/subscriptions")),
            logs: route == Some("/logs"),
            file_logging: false,
        }
    }
}

#[derive(Clone)]
pub(crate) struct Backend {
    #[cfg(windows)]
    pub(crate) session_end: viabox_core::SessionEnd,
    jobs: Sender<Command>,
    file_logs: Sender<file_logs::Record>,
    event_tx: Sender<Event>,
    visible: watch::Sender<Streams>,
    last_input: watch::Sender<Instant>,
    shutdown: Sender<()>,
    stopped: Receiver<()>,
    desktop_path: PathBuf,
}

impl Global for Backend {}

pub(crate) struct Worker {
    pub backend: Backend,
    events: Receiver<Event>,
    #[cfg(windows)]
    pub tray_ready: Option<tokio::sync::oneshot::Sender<()>>,
    pub model: Option<ProfileState>,
    pub desktop: DesktopPreferences,
    pub thread: Option<JoinHandle<()>>,
}

pub(crate) fn open(resume_tun: bool) -> Result<Worker> {
    crate::i18n::Language::System.apply();
    let data = data_directory()?;
    fs::create_dir_all(&data).map_err(error)?;
    let exe = env::current_exe().map_err(error)?;
    let desktop_path = data.join("desktop.json");
    let saved = read_desktop(&desktop_path)?;
    let first_run = saved.is_none();
    let desktop = saved.unwrap_or_else(|| DesktopPreferences {
        language: crate::i18n::Language::installed(&exe),
        ..Default::default()
    });
    desktop.language.apply();

    #[cfg(windows)]
    let scheduled_logon = crate::autostart::scheduled_logon();

    let sing_box = exe.with_file_name(if cfg!(windows) {
        "sing-box.exe"
    } else {
        "sing-box"
    });

    let mut core = Core::open_with_defaults(
        CoreOptions {
            data_dir: data.clone(),
            sing_box,
        },
        &crate::i18n::builtin_names(),
    )
    .map_err(error)?;
    if first_run {
        save_desktop(&desktop_path, desktop.clone())?;
    }

    let log_dir = data.join("logs");
    let mut model = ProfileState::new(core.snapshot(), data);
    #[cfg(target_os = "linux")]
    if exe == Path::new("/usr/lib/viabox/viabox") {
        model.tun_authorized = Some(false);
    }
    let days = desktop.history_days;
    model.tun_changing = resume_tun;
    let startup_tun =
        (resume_tun && !model.settings.tun_enabled).then(|| model.settings.tun.clone());
    let (jobs, requests) = async_channel::bounded(64);
    let (file_logs, records) = async_channel::unbounded();
    let (event_tx, events) = async_channel::bounded(32);
    let worker_events = event_tx.clone();
    let (visible, visibility) = watch::channel(Streams::default());
    let (last_input, activity) = watch::channel(Instant::now());
    let (shutdown, quit) = async_channel::bounded(1);
    let (done, stopped) = async_channel::bounded(1);

    #[cfg(windows)]
    let (tray_ready, wait_for_tray) = if scheduled_logon || (desktop.silent && !resume_tun) {
        let (ready, wait) = tokio::sync::oneshot::channel();
        (Some(ready), Some(wait))
    } else {
        (None, None)
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(error)?;

    #[cfg(windows)]
    let session_end = core.session_end();
    let thread = thread::Builder::new()
        .name("viabox-backend".into())
        .spawn(move || {
            runtime.block_on(async {
                #[cfg(windows)]
                if let Some(wait) = wait_for_tray
                    && !await_tray(wait, &quit).await
                {
                    return;
                }
                let writer = tokio::spawn(file_logs::run(log_dir, records, worker_events.clone()));
                run(
                    &mut core,
                    requests,
                    quit,
                    visibility,
                    activity,
                    startup_tun,
                    worker_events,
                    days,
                )
                .await;
                if let Err(error) = writer.await {
                    eprintln!("ViaBox log task: {error}");
                }
            });
            drop(core);
            let _ = done.try_send(());
        })
        .map_err(error)?;

    let backend = Backend {
        #[cfg(windows)]
        session_end,
        jobs,
        file_logs,
        event_tx,
        visible,
        last_input,
        shutdown,
        stopped,
        desktop_path,
    };

    Ok(Worker {
        backend,
        events,
        #[cfg(windows)]
        tray_ready,
        model: Some(model),
        desktop,
        thread: Some(thread),
    })
}

#[cfg(windows)]
async fn await_tray(ready: tokio::sync::oneshot::Receiver<()>, quit: &Receiver<()>) -> bool {
    tokio::select! {
        biased;
        _ = quit.recv() => false,
        registered = ready => registered.is_ok(),
    }
}

impl Backend {
    pub(crate) fn stop(&self) {
        self.file_logs.close();
        self.jobs.close();
        self.shutdown.close();
        self.event_tx.close();
    }

    pub(crate) async fn stopped(&self) {
        let _ = self.stopped.recv().await;
    }

    pub(crate) fn visible(&self, route: Option<&str>) {
        self.visible
            .send_if_modified(|streams| streams.switch(route));
    }

    pub(crate) fn record_input(&self) {
        self.last_input.send_replace(Instant::now());
    }

    pub(crate) fn apply_on_leave(&self) {
        let _ = self.jobs.try_send(Command::ApplyPending);
    }
}

impl Worker {
    pub(crate) fn install(&self, cx: &mut App) {
        cx.set_global(self.backend.clone());
        if self.desktop.file_logging {
            configure_logging(cx, &self.desktop);
        }
        #[cfg(target_os = "linux")]
        if model(cx).read(cx).tun_authorized.is_some() {
            let response = request(cx, |tx| Command::TunAccess(None, tx));
            cx.spawn(async move |cx| {
                let result = response.await;
                cx.update(|cx| match result {
                    Ok(saved) => model(cx).update(cx, |state, cx| {
                        state.tun_authorized = Some(saved);
                        cx.notify();
                    }),
                    Err(error) => NOTIFICATIONS.notify(Failure {
                        cx,
                        window: None,
                        error,
                    }),
                });
            })
            .detach();
        }
        #[cfg(any(windows, target_os = "linux"))]
        {
            let (tx, rx) = async_channel::bounded(1);
            std::thread::spawn(move || {
                let _ = tx.try_send(crate::autostart::enabled());
            });
            cx.spawn(async move |cx| {
                if let Ok(Ok(enabled)) = rx.recv().await {
                    cx.update(|cx| {
                        desktop(cx).update(cx, |model, cx| {
                            model.auto_launch = enabled;
                            cx.notify();
                        });
                    });
                }
            })
            .detach();
        }
        let events = self.events.clone();
        cx.spawn(async move |cx| {
            while let Ok(event) = events.recv().await {
                cx.update(|cx| receive_event(event, cx));
            }
        })
        .detach();
    }
}

fn configure_logging(cx: &mut App, prefs: &DesktopPreferences) {
    let backend = cx.global::<Backend>();
    let limit = prefs.file_logging.then_some(prefs.log_file_limit);
    let sender = backend.file_logs.clone();
    let _ = sender.try_send(file_logs::Record::Configure(limit));
    backend
        .visible
        .send_modify(|streams| streams.file_logging = prefs.file_logging);
    logs(cx).update(cx, |state, _| {
        state.file = prefs.file_logging.then_some(sender);
    });
}

pub(crate) fn edit_desktop(cx: &mut App, edit: impl FnOnce(&mut DesktopPreferences)) {
    let handle = desktop(cx);
    let old = handle.read(cx).clone();
    let next = handle.update(cx, |prefs, cx| {
        edit(prefs);
        cx.notify();
        prefs.clone()
    });
    let path = cx.global::<Backend>().desktop_path.clone();
    let response = request(cx, |tx| Command::Desktop(path, next.clone(), tx));
    cx.spawn(async move |cx| {
        if let Err(error) = response.await {
            cx.update(|cx| {
                handle.update(cx, |prefs, cx| {
                    if *prefs == next {
                        *prefs = old;
                        prefs.language.apply();
                        cx.notify();
                    }
                });
                NOTIFICATIONS.notify(Failure {
                    cx,
                    window: None,
                    error: error.context("error.save"),
                });
            });
        } else if old.file_logging != next.file_logging
            || (next.file_logging && old.log_file_limit != next.log_file_limit)
        {
            cx.update(|cx| configure_logging(cx, &next));
        }
    })
    .detach();
}

pub(crate) fn set_language(cx: &mut App, language: crate::i18n::Language) {
    language.apply();
    edit_desktop(cx, |d| d.language = language);
    cx.refresh_windows();
}

#[cfg(any(windows, target_os = "linux"))]
pub(crate) fn set_auto_launch(cx: &mut App, enabled: bool) {
    let window = cx.active_window();
    let task = cx
        .background_executor()
        .spawn(async move { crate::autostart::set_enabled(enabled) });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| match result {
            Ok(()) => edit_desktop(cx, |d| d.auto_launch = enabled),
            Err(e) => NOTIFICATIONS.notify(Failure {
                cx,
                window,
                error: e,
            }),
        });
    })
    .detach();
}

pub(crate) fn restart(cx: &mut App, window: Option<AnyWindowHandle>) {
    let handle = model(cx);
    if handle.read(cx).applying_changes {
        return;
    }

    handle.update(cx, |model, cx| {
        model.applying_changes = true;
        cx.notify();
    });
    let request = request(cx, Command::Restart);
    cx.spawn(async move |cx| {
        let result = request.await;
        cx.update(|cx| {
            handle.update(cx, |model, cx| {
                model.applying_changes = false;
                cx.notify();
            });
            if let Err(message) = result {
                apply_failure(cx, window, message);
            }
        });
    })
    .detach();
}

fn apply_failure(cx: &mut App, window: Option<AnyWindowHandle>, error: AppError) {
    if error.is_start_failure() {
        NOTIFICATIONS.notify(EngineFailure::new(cx, error));
    } else {
        NOTIFICATIONS.notify(Failure { cx, window, error });
    }
}

async fn reapply(core: &mut Core) -> Result<()> {
    match apply(core).await {
        Err(error) if core.engine_info().is_none() => Err(error.start_failed()),
        result => result,
    }
}

async fn apply(core: &mut Core) -> Result<()> {
    if !core.engine_executable().is_file() {
        return Err(AppError::key("backend.engine_missing"));
    }

    let permissions = EnginePermissions {
        tun: core.profile().settings.tun_enabled,
    };

    #[cfg(windows)]
    if permissions.tun {
        check_tun_privileges()?;
    }

    if core.engine_info().is_some() {
        core.apply(permissions).await.map_err(error)
    } else {
        core.start(permissions).await.map_err(error)
    }
}

pub(crate) fn tun(cx: &mut App, window: &mut Window, enable: bool) {
    let handle = model(cx);
    let state = handle.read(cx);
    if state.tun_changing || state.applying_changes || state.settings.tun_enabled == enable {
        return;
    }

    #[cfg(target_os = "linux")]
    if enable && state.tun_authorized == Some(false) && !desktop(cx).read(cx).tun_prompted {
        crate::app::confirm_tun_access(window, cx);
        return;
    }

    #[cfg(windows)]
    if enable {
        match crate::autostart::is_elevated() {
            Ok(true) => {}
            Ok(false) => {
                crate::app::confirm_tun_elevation(window, cx);
                return;
            }
            Err(error) => {
                NOTIFICATIONS.notify(Failure {
                    cx,
                    window: Some(window.window_handle()),
                    error: AppError::cause("backend.tun_check", error),
                });
                return;
            }
        }
    }

    change_tun(cx, window.window_handle(), enable);
}

pub(crate) fn change_tun(cx: &mut App, window: AnyWindowHandle, enable: bool) {
    let handle = model(cx);
    handle.update(cx, |model, cx| {
        model.tun_changing = true;
        cx.notify();
    });
    let request = request(cx, |tx| Command::Tun(enable, tx));
    cx.spawn(async move |cx| {
        let result = request.await;
        cx.update(|cx| {
            handle.update(cx, |model, cx| {
                model.tun_changing = false;
                cx.notify();
            });
            if let Err(error) = result {
                apply_failure(cx, Some(window), error);
                return;
            }
            #[cfg(target_os = "linux")]
            if enable
                && handle.read(cx).tun_authorized.is_some()
                && !desktop(cx).read(cx).tun_prompted
            {
                edit_desktop(cx, |prefs| prefs.tun_prompted = true);
            }
        });
    })
    .detach();
}

#[cfg(target_os = "linux")]
pub(crate) fn set_tun_access(cx: &mut App, enable: bool, start: Option<AnyWindowHandle>) {
    let handle = model(cx);
    if handle.read(cx).tun_changing || handle.read(cx).tun_authorized != Some(!enable) {
        return;
    }
    handle.update(cx, |state, cx| {
        state.tun_changing = true;
        cx.notify();
    });
    let window = start.or_else(|| cx.active_window());
    let response = request(cx, |tx| Command::TunAccess(Some(enable), tx));
    cx.spawn(async move |cx| {
        let result = response.await;
        cx.update(|cx| {
            handle.update(cx, |state, cx| {
                state.tun_changing = false;
                if let Ok(saved) = result {
                    state.tun_authorized = Some(saved);
                }
                cx.notify();
            });
            if let Err(error) = result {
                NOTIFICATIONS.notify(Failure { cx, window, error });
                return;
            }
            let message = if enable {
                "backend.tun_granted"
            } else {
                "backend.tun_revoked"
            };
            NOTIFICATIONS.notify(Completed {
                cx,
                window,
                text: crate::i18n::tr(message),
            });
            if let Some(window) = start {
                change_tun(cx, window, true);
            }
        });
    })
    .detach();
}

#[cfg(windows)]
fn check_tun_privileges() -> Result<()> {
    let elevated = crate::autostart::is_elevated()
        .map_err(|error| AppError::cause("backend.tun_check", error))?;
    if !elevated {
        return Err(AppError::key("backend.tun_admin"));
    }
    Ok(())
}

mod worker;
use worker::run;

#[cfg(test)]
use worker::start_engine;
fn data_directory() -> Result<PathBuf> {
    if let Some(directory) = env::var_os("VIABOX_DATA_DIR") {
        return Ok(PathBuf::from(directory));
    }
    #[cfg(windows)]
    let directory = env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(windows))]
    let directory = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")));
    directory
        .map(|path| path.join("Viabox"))
        .ok_or_else(|| AppError::key("backend.data_missing"))
}

fn read_desktop(path: &Path) -> Result<Option<DesktopPreferences>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(failure) => Err(failure.into()),
    }
}

fn save_desktop(path: &Path, desktop: DesktopPreferences) -> Result<()> {
    let value = serde_json::to_vec(&desktop).map_err(error)?;
    let parent = path
        .parent()
        .ok_or_else(|| AppError::key("backend.settings_missing"))?;
    if fs::read(path).ok().as_deref() == Some(value.as_slice()) {
        return Ok(());
    }
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
    file.write_all(&value).map_err(error)?;
    file.persist(path).map_err(error)?;
    Ok(())
}

pub(crate) fn error(error: impl Into<AppError>) -> AppError {
    error.into()
}

#[cfg(test)]
mod tests;
