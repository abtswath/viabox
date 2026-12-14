use crate::i18n::tr;
use std::{
    env,
    ffi::OsStr,
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process,
    ptr::null_mut,
};

use windows::{
    Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    },
    core::GUID,
};
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_CANCELLED, GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser},
    System::Threading::{
        CreateEventW, EVENT_MODIFY_STATE, GetCurrentProcess, GetExitCodeProcess, OpenEventW,
        OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        SetEvent, WaitForMultipleObjects, WaitForSingleObject,
    },
    UI::{
        Shell::{
            SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
            ShellExecuteExW,
        },
        WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId, SW_SHOWNORMAL},
    },
};

const RESUME_TUN: &str = "--resume-tun";
const DIFFERENT_USER: i32 = 21;
const HANDOFF_FAILED: i32 = 22;
const CHILD_READY_TIMEOUT_MS: u32 = 15_000;
const PARENT_EXIT_TIMEOUT_MS: u32 = 30_000;

pub(crate) fn foreground_owner() -> usize {
    let window = unsafe { GetForegroundWindow() };
    let mut pid = 0;
    if !window.is_null() {
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
    }
    if pid == process::id() {
        window as usize
    } else {
        0
    }
}

pub(crate) fn request(owner: usize) -> io::Result<bool> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }
        .ok()
        .map_err(io::Error::other)?;
    let _apartment = Apartment;

    let nonce = format!("{:032x}", GUID::new().map_err(io::Error::other)?.to_u128());
    let pid = process::id();
    let event_name = handoff_event_name(pid, &nonce);
    let ready = unsafe { CreateEventW(std::ptr::null(), 1, 0, event_name.as_ptr()) };
    let status = unsafe { GetLastError() };
    let ready = owned_handle(ready)?;
    if status == ERROR_ALREADY_EXISTS {
        return Err(io::Error::other(tr("elevation.started")));
    }

    let executable = env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or_else(|| io::Error::other(tr("elevation.directory")))?;
    let directory = wide(directory.as_os_str());
    let executable = wide(executable.as_os_str());
    let verb = wide(OsStr::new("runas"));
    let arguments = wide(OsStr::new(&format!("{RESUME_TUN} {pid} {nonce}")));
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC | SEE_MASK_NOCLOSEPROCESS,
        hwnd: owner as _,
        lpVerb: verb.as_ptr(),
        lpFile: executable.as_ptr(),
        lpParameters: arguments.as_ptr(),
        lpDirectory: directory.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    if unsafe { ShellExecuteExW(&mut launch) } == 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_CANCELLED as i32) {
            return Ok(false);
        }
        return Err(error);
    }
    if launch.hProcess.is_null() {
        return Err(io::Error::other(tr("elevation.no_process")));
    }
    let child = owned_handle(launch.hProcess)?;
    let handles = [child.as_raw_handle(), ready.as_raw_handle()];
    match unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, CHILD_READY_TIMEOUT_MS) } {
        result if result == WAIT_OBJECT_0 + 1 => Ok(true),
        WAIT_OBJECT_0 => {
            let mut code = 0;
            if unsafe { GetExitCodeProcess(child.as_raw_handle(), &mut code) } != 0
                && code == DIFFERENT_USER as u32
            {
                return Err(io::Error::other(tr("elevation.account")));
            }
            Err(io::Error::other(tr("elevation.early_exit")))
        }
        WAIT_TIMEOUT => Err(io::Error::other(tr("elevation.timeout"))),
        _ => Err(io::Error::last_os_error()),
    }
}

pub(crate) fn resume_tun() -> bool {
    let mut args = env::args_os().skip(1);
    if args.next().as_deref() != Some(OsStr::new(RESUME_TUN)) {
        return false;
    }
    let pid = args
        .next()
        .and_then(|value| value.to_str()?.parse::<u32>().ok());
    let nonce = args.next().and_then(|value| value.into_string().ok());
    let (Some(pid), Some(nonce), None) = (pid, nonce, args.next()) else {
        process::exit(HANDOFF_FAILED);
    };
    if pid == 0
        || pid == process::id()
        || nonce.len() != 32
        || !nonce.bytes().all(|byte| byte.is_ascii_hexdigit())
        || !crate::autostart::is_elevated().unwrap_or(false)
    {
        process::exit(HANDOFF_FAILED);
    }
    match wait_for_previous_instance(pid, &nonce) {
        Ok(true) => true,
        Ok(false) => process::exit(DIFFERENT_USER),
        Err(error) => {
            eprintln!("ViaBox elevation handoff: {error}");
            process::exit(HANDOFF_FAILED);
        }
    }
}

fn wait_for_previous_instance(pid: u32, nonce: &str) -> io::Result<bool> {
    let parent = owned_handle(unsafe {
        OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
            0,
            pid,
        )
    })?;
    if !same_user(parent.as_raw_handle(), unsafe { GetCurrentProcess() })? {
        return Ok(false);
    }
    let name = handoff_event_name(pid, nonce);
    let ready = owned_handle(unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) })?;
    if unsafe { SetEvent(ready.as_raw_handle()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    match unsafe { WaitForSingleObject(parent.as_raw_handle(), PARENT_EXIT_TIMEOUT_MS) } {
        WAIT_OBJECT_0 => Ok(true),
        WAIT_TIMEOUT => Err(io::Error::other(tr("elevation.pending"))),
        _ => Err(io::Error::last_os_error()),
    }
}

fn same_user(left: HANDLE, right: HANDLE) -> io::Result<bool> {
    let left = token_user(left)?;
    let right = token_user(right)?;
    let left_user = unsafe { &*left.as_ptr().cast::<TOKEN_USER>() };
    let right_user = unsafe { &*right.as_ptr().cast::<TOKEN_USER>() };
    Ok(unsafe { EqualSid(left_user.User.Sid, right_user.User.Sid) } != 0)
}

fn token_user(process: HANDLE) -> io::Result<Vec<usize>> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = owned_handle(token)?;
    let mut bytes = 0;
    unsafe { GetTokenInformation(token.as_raw_handle(), TokenUser, null_mut(), 0, &mut bytes) };
    if bytes < size_of::<TOKEN_USER>() as u32 {
        return Err(io::Error::last_os_error());
    }
    let mut buffer = vec![0_usize; (bytes as usize).div_ceil(size_of::<usize>())];
    let size = bytes;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size,
            &mut bytes,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(buffer)
}

fn owned_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn handoff_event_name(pid: u32, nonce: &str) -> Vec<u16> {
    wide(OsStr::new(&format!(
        r"Local\ViaBox.ResumeTun.{pid}.{nonce}"
    )))
}

fn wide(value: &OsStr) -> Vec<u16> {
    value.encode_wide().chain(Some(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;

    #[test]
    fn handoff_requires_a_ready_event_from_the_original_instance() {
        let current = unsafe { GetCurrentProcess() };
        assert!(same_user(current, current).unwrap());
        let nonce = format!("{:032x}", GUID::new().unwrap().to_u128());
        let error = wait_for_previous_instance(process::id(), &nonce).unwrap_err();
        assert_eq!(error.raw_os_error(), Some(ERROR_FILE_NOT_FOUND as i32));
    }
}
