use crate::i18n::tr;
#[cfg(windows)]
use crate::notifications::{Failure, NOTIFICATIONS};
#[cfg(windows)]
use crate::state::model;
use crate::{
    backend::{self, Backend},
    layout::Layout,
    pages,
    router::{Router, mount},
    state::Session,
    theme,
};
use gpui_kit::component::WindowExt;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Entity, Global, QuitMode, Result, Task, Window,
    WindowBackgroundAppearance, WindowBounds, WindowOptions, application, assets::AllAssets,
    component::TitleBar, init, open_window, px, size,
};

pub fn run(resume_tun: bool) {
    let mut worker = match backend::open(resume_tun) {
        Ok(worker) => worker,
        Err(error) => {
            eprintln!("Viabox: {}", error.diagnostic());
            return;
        }
    };
    let stop = worker.backend.clone();
    let thread = worker.thread.take();
    let application = application().with_assets(AllAssets);
    application.run(move |cx| {
        init(cx);
        theme::init(cx);
        #[cfg(feature = "devtools")]
        gpui_devtools::init(cx);

        let initial = worker.model.take().expect("backend model installed once");
        let silent = worker.desktop.silent && !resume_tun;
        let theme_mode = worker.desktop.theme;
        #[cfg(windows)]
        let prompt_startup_tun =
            initial.settings.tun_enabled && matches!(crate::autostart::is_elevated(), Ok(false));
        let session = Session::new(initial, worker.desktop.clone(), cx);
        cx.set_global(session);
        use gpui_kit::component::{Theme, ThemeMode};
        match theme_mode {
            1 => Theme::change(ThemeMode::Light, None, cx),
            2 => Theme::change(ThemeMode::Dark, None, cx),
            _ => {}
        }
        worker.install(cx);
        cx.set_quit_mode(QuitMode::Explicit);
        cx.set_global(WindowState {
            #[cfg(windows)]
            prompt_startup_tun,
            ..Default::default()
        });
        cx.on_app_quit(|cx| {
            let backend = cx.global::<Backend>().clone();
            backend.stop();
            async move { backend.stopped().await }
        })
        .detach();
        cx.on_window_closed(|cx, closed| {
            let state = cx.global::<WindowState>();
            if state
                .handle
                .is_none_or(|handle| handle.window_id() != closed)
            {
                return;
            }
            #[cfg(any(windows, target_os = "linux"))]
            let close_to_tray = !state.quitting;
            if let Some(router) = cx.try_global::<Router>() {
                let path = router.state().read(cx).current().to_owned();
                cx.global_mut::<WindowState>().path = Some(path);
                cx.remove_global::<Router>();
            }
            cx.global_mut::<WindowState>().handle = None;
            let backend = cx.global::<Backend>();
            backend.visible(None);
            #[cfg(any(windows, target_os = "linux"))]
            if close_to_tray {
                backend.apply_on_leave();
            }
            crate::state::connections(cx).update(cx, |v, _| {
                v.connection_rows.clear();
                v.connections_by_id.clear();
            });
            crate::state::logs(cx).update(cx, |v, _| {
                if v.file.is_none() {
                    v.logs.clear();
                }
            });
            crate::state::runtime(cx).update(cx, |v, _| v.samples.clear());
            #[cfg(not(any(windows, target_os = "linux")))]
            quit(cx);
        })
        .detach();

        #[cfg(target_os = "linux")]
        crate::linux_tray::start(cx, silent);
        #[cfg(windows)]
        {
            let tray = crate::tray::start(cx);
            if let Some(ready) = worker.tray_ready {
                cx.spawn(async move |cx| {
                    tray.await;
                    if ready.send(()).is_ok() && !silent {
                        cx.update(show_main_window);
                    }
                })
                .detach();
            } else {
                tray.detach();
                show_main_window(cx);
            }
        }
        #[cfg(not(any(windows, target_os = "linux")))]
        show_main_window(cx);
    });
    stop.stop();
    if let Some(thread) = thread {
        let _ = thread.join();
    }
}

#[derive(Default)]
struct WindowState {
    handle: Option<AnyWindowHandle>,
    #[cfg(not(target_os = "linux"))]
    opening: bool,
    quitting: bool,
    #[cfg(windows)]
    elevating: bool,
    #[cfg(windows)]
    prompt_startup_tun: bool,
    path: Option<String>,
}

impl Global for WindowState {}

#[cfg(target_os = "linux")]
pub(crate) fn confirm_tun_access(window: &mut Window, cx: &mut App) {
    use gpui_kit::{ParentElement, component::checkbox::Checkbox};
    use std::{cell::Cell, rc::Rc};

    let remember = Rc::new(Cell::new(false));
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let checkbox = remember.clone();
        let choice = remember.clone();
        dialog
            .confirm()
            .title(tr("app.tun_admin"))
            .description(tr("app.linux_tun_prompt"))
            .child(
                Checkbox::new("remember-tun-access")
                    .label(tr("settings.remember_tun"))
                    .checked(remember.get())
                    .on_change(move |checked, window, _| {
                        checkbox.set(*checked);
                        window.refresh();
                    }),
            )
            .cancel_text(tr("common.cancel"))
            .ok_text(tr("ui.confirm"))
            .on_ok(move |_, window, cx| {
                if choice.get() {
                    backend::set_tun_access(cx, true, Some(window.window_handle()));
                } else {
                    backend::change_tun(cx, window.window_handle(), true);
                }
                true
            })
    });
}

#[cfg(windows)]
pub(crate) fn confirm_tun_elevation(window: &mut Window, cx: &mut App) {
    let state = cx.global::<WindowState>();
    if state.elevating || state.quitting {
        return;
    }
    window.open_alert_dialog(cx, |dialog, _, _| {
        dialog
            .confirm()
            .title(tr("app.tun_admin"))
            .description(tr("app.tun_prompt"))
            .cancel_text(tr("common.cancel"))
            .ok_text(tr("app.restart_admin"))
            .on_ok(|_, window, cx| {
                restart_for_tun(window.window_handle(), cx);
                true
            })
    });
}

#[cfg(windows)]
fn restart_for_tun(window: AnyWindowHandle, cx: &mut App) {
    let state = cx.global_mut::<WindowState>();
    if state.elevating || state.quitting {
        return;
    }
    state.elevating = true;
    model(cx).update(cx, |model, cx| {
        model.tun_changing = true;
        cx.notify();
    });
    let owner = crate::elevation::foreground_owner();
    let (send, request) = async_channel::bounded(1);
    if let Err(error) = std::thread::Builder::new()
        .name("viabox-elevation".into())
        .spawn(move || {
            let _ = send.try_send(crate::elevation::request(owner));
        })
    {
        finish_tun_elevation(cx);
        NOTIFICATIONS.notify(Failure {
            cx,
            window: Some(window),
            error: crate::error::AppError::cause("app.request_failed", error),
        });
        return;
    }
    cx.spawn(async move |cx| {
        let result = request
            .recv()
            .await
            .map_err(std::io::Error::other)
            .flatten();
        cx.update(|cx| match result {
            Ok(true) => quit(cx),
            Ok(false) => finish_tun_elevation(cx),
            Err(error) => {
                finish_tun_elevation(cx);
                NOTIFICATIONS.notify(Failure {
                    cx,
                    window: Some(window),
                    error: crate::error::AppError::cause("app.restart_failed", error),
                })
            }
        });
    })
    .detach();
}

#[cfg(windows)]
fn finish_tun_elevation(cx: &mut App) {
    cx.global_mut::<WindowState>().elevating = false;
    model(cx).update(cx, |model, cx| {
        model.tun_changing = false;
        cx.notify();
    });
}

pub(crate) fn can_close_window(window: &mut Window, cx: &mut App) -> bool {
    if window.focused(cx).is_some()
        && !window.has_active_dialog(cx)
        && cx
            .try_global::<Router>()
            .is_some_and(|router| router.state().read(cx).current() == "/settings")
    {
        crate::ui::after_input_blur(window, cx, |window, cx| {
            if can_hide_window(window, cx) {
                window.remove_window();
            }
        });
        return false;
    }

    can_hide_window(window, cx)
}

fn can_hide_window(window: &mut Window, cx: &mut App) -> bool {
    #[cfg(windows)]
    let available = crate::tray::ensure_registered(cx);
    #[cfg(target_os = "linux")]
    let available = crate::linux_tray::available(cx);
    #[cfg(not(any(windows, target_os = "linux")))]
    let available = true;
    if available {
        return true;
    }

    if !window.has_active_dialog(cx) && !cx.global::<WindowState>().quitting {
        crate::ui::confirm_action(
            tr("tray.quit"),
            tr("app.tray_unavailable"),
            window,
            cx,
            |cx| {
                quit(cx);
                Ok(())
            },
        );
    }
    false
}

pub(crate) fn quit(cx: &mut App) {
    let state = cx.global_mut::<WindowState>();
    if state.quitting {
        return;
    }
    state.quitting = true;
    let backend = cx.global::<Backend>().clone();
    backend.stop();
    cx.spawn(async move |cx| {
        backend.stopped().await;
        cx.update(|cx| cx.quit());
    })
    .detach();
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn show_main_window(cx: &mut App) {
    let state = cx.global::<WindowState>();
    if state.opening || state.quitting {
        return;
    }
    if let Some(handle) = state.handle
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    cx.global_mut::<WindowState>().opening = true;
    let task = open_main_window(cx, false);
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            cx.global_mut::<WindowState>().opening = false;
            if let Err(error) = result {
                eprintln!("Viabox: {error}");
            }
        });
    })
    .detach();
}

pub(crate) fn open_main_window(
    cx: &mut App,
    silent: bool,
) -> Task<Result<(AnyWindowHandle, Entity<Layout>)>> {
    let initial = cx
        .global::<WindowState>()
        .path
        .clone()
        .unwrap_or_else(|| "/".into());
    let mut router = Router::new(cx);
    router.register(pages::routes());

    open_window(
        WindowOptions {
            app_id: Some("viabox".to_owned()),
            window_bounds: Some(WindowBounds::centered(None, size(px(1260.), px(780.)), cx)),
            window_background: WindowBackgroundAppearance::Transparent,
            window_min_size: Some(size(px(1040.), px(640.))),
            app_owns_titlebar_drag: true,
            focus: !silent,
            titlebar: Some(TitleBar::title_bar_options()),
            ..Default::default()
        },
        cx,
        move |window, cx| {
            window.set_window_title("ViaBox");
            window.on_window_should_close(cx, can_close_window);
            cx.global_mut::<WindowState>().handle = Some(window.window_handle());
            cx.global::<Backend>().visible(Some(&initial));
            let layout = cx.new(|_| Layout::default());
            mount(router, layout.entity_id(), &initial, cx);
            #[cfg(windows)]
            if std::mem::take(&mut cx.global_mut::<WindowState>().prompt_startup_tun)
                && model(cx).read(cx).settings.tun_enabled
            {
                window.defer(cx, confirm_tun_elevation);
            }

            layout
        },
    )
}
