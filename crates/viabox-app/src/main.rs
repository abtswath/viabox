#![cfg_attr(all(windows, feature = "windows-gui"), windows_subsystem = "windows")]

rust_i18n::i18n!("locales", fallback = "en");

mod app;
#[cfg(target_os = "linux")]
#[path = "platform/linux/autostart.rs"]
mod autostart;
#[cfg(windows)]
#[path = "platform/windows/autostart.rs"]
mod autostart;
mod backend;
#[cfg(windows)]
#[path = "platform/windows/elevation.rs"]
mod elevation;
mod error;
mod i18n;
mod lan;
mod layout;
#[cfg(target_os = "linux")]
#[path = "platform/linux/linux_tray.rs"]
mod linux_tray;
mod notifications;
mod pages;
mod preferences;
mod router;
mod state;
mod theme;
#[cfg(windows)]
#[path = "platform/windows/tray.rs"]
mod tray;
#[cfg(target_os = "linux")]
#[path = "platform/linux/tun_access.rs"]
mod tun_access;
mod ui;

fn main() {
    #[cfg(windows)]
    let resume_tun = elevation::resume_tun();
    #[cfg(not(windows))]
    let resume_tun = false;
    app::run(resume_tun);
}
