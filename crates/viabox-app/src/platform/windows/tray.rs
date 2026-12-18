use crate::i18n::tr;
use std::{
    cell::Cell,
    mem::size_of,
    ptr::{null, null_mut},
    rc::Rc,
    time::Duration,
};

use gpui_kit::{App, AsyncApp, Global, Task};
use windows_sys::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Shell::{
                DefSubclassProc, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_ERROR,
                NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4,
                NOTIFYICONDATAW, RemoveWindowSubclass, SetWindowSubclass, Shell_NotifyIconW,
            },
            WindowsAndMessaging::{
                AppendMenuW, CheckMenuRadioItem, CreatePopupMenu, CreateWindowExW, DestroyIcon,
                DestroyMenu, DestroyWindow, GetCursorPos, GetSystemMetrics, IDI_APPLICATION,
                IMAGE_ICON, LoadIconW, LoadImageW, MF_BYCOMMAND, MF_SEPARATOR, MF_STRING,
                PostMessageW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON,
                SetForegroundWindow, TPM_RIGHTBUTTON, TrackPopupMenu, WM_APP, WM_COMMAND,
                WM_CONTEXTMENU, WM_ENDSESSION, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY,
                WM_NULL, WM_RBUTTONUP, WS_POPUP,
            },
        },
    },
    w,
};

use crate::{
    app, backend,
    pages::set_outbound_mode,
    state::{Outbound, OutboundMode, model},
};

const TRAY_MESSAGE: u32 = WM_APP + 0x41;
const TRAY_ID: u32 = 1;
const APP_ICON_RESOURCE_ID: usize = 1;
const SHOW_COMMAND: i32 = 1;
const QUIT_COMMAND: i32 = 2;
const RESTART_COMMAND: i32 = 3;
const RULE_COMMAND: i32 = 4;
const GLOBAL_COMMAND: i32 = 5;
const DIRECT_COMMAND: i32 = 6;
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

struct Tray(Rc<TrayState>);

impl Global for Tray {}

pub(crate) fn start(cx: &mut App) -> Task<()> {
    if ensure_registered(cx) {
        return Task::ready(());
    }

    let executor = cx.background_executor().clone();
    cx.spawn(async move |cx| {
        let mut delay = Duration::from_secs(1);
        loop {
            executor.timer(delay).await;
            if cx.update(ensure_registered) {
                break;
            }
            delay = (delay * 2).min(Duration::from_secs(10));
        }
    })
}

pub(crate) fn ensure_registered(cx: &mut App) -> bool {
    if cx
        .try_global::<Tray>()
        .is_none_or(|tray| !tray.0.window_alive.get())
    {
        let Some(tray) = Tray::new(cx) else {
            return false;
        };
        cx.set_global(tray);
    }
    cx.global::<Tray>().0.register()
}

pub(crate) fn notify(cx: &mut App, message: &str) -> bool {
    if !ensure_registered(cx) {
        return false;
    }

    let mut data = cx.global::<Tray>().0.icon_data();
    data.uFlags = NIF_INFO;
    data.dwInfoFlags = NIIF_ERROR;
    data.szInfoTitle = notification_text("ViaBox");
    data.szInfo = notification_text(message);
    unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) != 0 }
}

fn notification_text<const N: usize>(text: &str) -> [u16; N] {
    let mut buffer = [0; N];
    let mut end = 0;
    for ch in text.chars() {
        if end + ch.len_utf16() >= N {
            break;
        }

        end += ch.encode_utf16(&mut buffer[end..]).len();
    }
    buffer
}

#[test]
fn notification_text_keeps_whole_characters_and_a_terminator() {
    assert_eq!(notification_text::<3>("A🚀"), [65, 0, 0]);
    assert_eq!(notification_text::<4>("A🚀B"), [65, 0xd83d, 0xde80, 0]);
}

enum TrayAction {
    Restart,
    Mode(OutboundMode),
    Show,
    Quit,
}

struct TrayState {
    session_end: viabox_core::SessionEnd,
    hwnd: HWND,
    app: AsyncApp,
    taskbar_created: u32,
    registered: Cell<bool>,
    window_alive: Cell<bool>,
}

impl Tray {
    fn new(cx: &App) -> Option<Self> {
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                w!("ViaBox Tray"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            )
        };
        if hwnd.is_null() {
            return None;
        }
        let state = Rc::new(TrayState {
            session_end: cx.global::<backend::Backend>().session_end.clone(),
            hwnd,
            app: cx.to_async(),
            taskbar_created: unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) },
            registered: Cell::new(false),
            window_alive: Cell::new(true),
        });
        let reference = Rc::as_ptr(&state) as usize;
        if unsafe { SetWindowSubclass(hwnd, Some(tray_message), TRAY_ID as usize, reference) } == 0
        {
            unsafe { DestroyWindow(hwnd) };
            return None;
        }
        Some(Self(state))
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.0.unregister();
        if self.0.window_alive.get() {
            unsafe {
                RemoveWindowSubclass(self.0.hwnd, Some(tray_message), TRAY_ID as usize);
                DestroyWindow(self.0.hwnd);
            }
        }
    }
}

impl TrayState {
    fn icon_data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            ..Default::default()
        }
    }

    fn register(&self) -> bool {
        if !self.window_alive.get() {
            return false;
        }
        if self.registered.get() {
            return true;
        }

        unsafe {
            let mut data = self.icon_data();
            data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
            data.uCallbackMessage = TRAY_MESSAGE;
            let icon = LoadImageW(
                GetModuleHandleW(null()),
                APP_ICON_RESOURCE_ID as _,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                0,
            );
            data.hIcon = if icon.is_null() {
                LoadIconW(null_mut(), IDI_APPLICATION)
            } else {
                icon
            };
            let mut tip = [0; 128];
            for (slot, unit) in tip.iter_mut().zip("ViaBox".encode_utf16()) {
                *slot = unit;
            }
            data.szTip = tip;
            let added = Shell_NotifyIconW(NIM_ADD, &data);
            if !icon.is_null() {
                DestroyIcon(icon);
            }
            if added == 0 {
                return false;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        self.registered.set(true);
        true
    }

    fn unregister(&self) {
        if self.registered.replace(false) {
            unsafe { Shell_NotifyIconW(NIM_DELETE, &self.icon_data()) };
        }
    }

    fn show(&self) {
        self.run(TrayAction::Show);
    }

    fn menu(&self) {
        let mode = self.app.clone().update(|cx| model(cx).read(cx).mode);
        let mut cursor = POINT::default();
        unsafe {
            if GetCursorPos(&mut cursor) == 0 {
                return;
            }
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(
                menu,
                MF_STRING,
                SHOW_COMMAND as usize,
                wide(tr("tray.show")).as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_STRING,
                RESTART_COMMAND as usize,
                wide(tr("tray.restart")).as_ptr(),
            );
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(
                menu,
                MF_STRING,
                RULE_COMMAND as usize,
                wide(tr("layout.routing")).as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_STRING,
                GLOBAL_COMMAND as usize,
                wide(tr("tray.global")).as_ptr(),
            );
            AppendMenuW(
                menu,
                MF_STRING,
                DIRECT_COMMAND as usize,
                wide(tr("tray.direct")).as_ptr(),
            );
            {
                let checked = match mode {
                    OutboundMode::Rule => RULE_COMMAND,
                    OutboundMode::Global => GLOBAL_COMMAND,
                    OutboundMode::Direct => DIRECT_COMMAND,
                };
                CheckMenuRadioItem(
                    menu,
                    RULE_COMMAND as u32,
                    DIRECT_COMMAND as u32,
                    checked as u32,
                    MF_BYCOMMAND,
                );
            }
            AppendMenuW(menu, MF_SEPARATOR, 0, null());
            AppendMenuW(
                menu,
                MF_STRING,
                QUIT_COMMAND as usize,
                wide(tr("tray.quit")).as_ptr(),
            );
            SetForegroundWindow(self.hwnd);
            TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                0,
                self.hwnd,
                null(),
            );
            DestroyMenu(menu);
            if !self.window_alive.get() {
                return;
            }
            PostMessageW(self.hwnd, WM_NULL, 0, 0);
        }
    }

    fn command(&self, command: i32) {
        match command {
            SHOW_COMMAND => self.show(),
            RESTART_COMMAND => self.run(TrayAction::Restart),
            RULE_COMMAND => self.run(TrayAction::Mode(OutboundMode::Rule)),
            GLOBAL_COMMAND => self.run(TrayAction::Mode(OutboundMode::Global)),
            DIRECT_COMMAND => self.run(TrayAction::Mode(OutboundMode::Direct)),
            QUIT_COMMAND => self.run(TrayAction::Quit),
            _ => {}
        }
    }

    fn run(&self, action: TrayAction) {
        self.app
            .spawn(async move |cx| {
                cx.update(|cx| match action {
                    TrayAction::Show => app::show_main_window(cx),
                    TrayAction::Quit => app::quit(cx),
                    TrayAction::Restart => backend::restart(cx, cx.active_window()),
                    TrayAction::Mode(mode) => {
                        let state = model(cx).read(cx);
                        let group = match state.fallback {
                            Outbound::Group(id) if mode == OutboundMode::Global => Some(id),
                            _ => None,
                        };
                        if mode == OutboundMode::Global && group.is_none() {
                            if let Some(handle) = cx.active_window() {
                                let _ = handle.update(cx, |_, window, cx| {
                                    set_outbound_mode(mode, window, cx)
                                });
                            } else {
                                app::show_main_window(cx);
                            }
                        } else {
                            backend::mode(cx, cx.active_window(), mode, group);
                        }
                    }
                });
            })
            .detach();
    }
}

unsafe extern "system" fn tray_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    reference: usize,
) -> LRESULT {
    let state = unsafe {
        let reference = reference as *const TrayState;
        Rc::increment_strong_count(reference);
        Rc::from_raw(reference)
    };
    match message {
        WM_ENDSESSION if wparam != 0 => {
            if let Err(error) = state.session_end.restore_proxy() {
                eprintln!("ViaBox system proxy recovery: {error}");
            }
            return 0;
        }
        WM_COMMAND if lparam == 0 => {
            state.command((wparam & 0xffff) as i32);
            return 0;
        }
        TRAY_MESSAGE => {
            match (lparam & 0xffff) as u32 {
                NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONUP | WM_LBUTTONDBLCLK => state.show(),
                WM_CONTEXTMENU | WM_RBUTTONUP => state.menu(),
                _ => {}
            }
            return 0;
        }
        WM_NCDESTROY => {
            state.unregister();
            state.window_alive.set(false);
            unsafe { RemoveWindowSubclass(hwnd, Some(tray_message), id) };
        }
        message if message != 0 && message == state.taskbar_created => {
            state.registered.set(false);
            if !state.register() {
                state
                    .app
                    .spawn(async move |cx| cx.update(start).await)
                    .detach();
            }
        }
        _ => {}
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}
