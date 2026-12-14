use crate::error::AppError;
use std::{
    env, io,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
};

use windows::{
    Win32::System::{
        Com::{
            CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        TaskScheduler::{
            ITaskFolder, ITaskService, TASK_CREATE_OR_UPDATE, TASK_LOGON_INTERACTIVE_TOKEN,
            TaskScheduler,
        },
        Variant::VARIANT,
    },
    core::{BSTR, Error, HRESULT},
};
use windows_sys::Win32::{
    Foundation::{APPMODEL_ERROR_NO_PACKAGE, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS},
    Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation},
    Storage::Packaging::Appx::GetCurrentPackageFamilyName,
    System::{
        SystemInformation::GetSystemDirectoryW,
        Threading::{GetCurrentProcess, OpenProcessToken},
    },
};

const TASK_NOT_FOUND: HRESULT = HRESULT(0x80070002_u32 as i32);
const STARTUP_ARGUMENT: &str = "--scheduled-logon";

pub(crate) fn scheduled_logon() -> bool {
    env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == STARTUP_ARGUMENT)
}

pub(crate) fn enabled() -> Result<bool, AppError> {
    scheduler(|folder, name, _| match unsafe { folder.GetTask(name) } {
        Ok(task) => Ok(unsafe { task.Enabled() }?.0 != 0),
        Err(error) if error.code() == TASK_NOT_FOUND => Ok(false),
        Err(error) => Err(error),
    })
}

pub(crate) fn set_enabled(enable: bool) -> Result<(), AppError> {
    if !enable {
        return scheduler(
            |folder, name, _| match unsafe { folder.DeleteTask(name, 0) } {
                Ok(()) => Ok(()),
                Err(error) if error.code() == TASK_NOT_FOUND => Ok(()),
                Err(error) => Err(error),
            },
        );
    }

    let elevated = is_elevated().map_err(AppError::from)?;
    let (executable, arguments, work_dir) = startup_command().map_err(AppError::from)?;
    scheduler(|folder, name, account| {
        let xml = BSTR::from(task_xml(
            account,
            &executable,
            &arguments,
            &work_dir,
            elevated,
        ));
        let empty = VARIANT::default();
        unsafe {
            folder.RegisterTask(
                name,
                &xml,
                TASK_CREATE_OR_UPDATE.0,
                &empty,
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
        }
        Ok(())
    })
}

fn package_family() -> io::Result<Option<String>> {
    let mut length = 0;
    let status = unsafe { GetCurrentPackageFamilyName(&mut length, null_mut()) };
    if status == APPMODEL_ERROR_NO_PACKAGE {
        return Ok(None);
    }
    if status != ERROR_INSUFFICIENT_BUFFER {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let mut buffer = vec![0; length as usize];
    let status = unsafe { GetCurrentPackageFamilyName(&mut length, buffer.as_mut_ptr()) };
    if status != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(status as i32));
    }
    let family = String::from_utf16_lossy(&buffer[..length.saturating_sub(1) as usize]);
    if family.is_empty()
        || !family
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        return Err(io::Error::other("invalid MSIX package family"));
    }
    Ok(Some(family))
}

fn startup_command() -> io::Result<(PathBuf, String, PathBuf)> {
    if let Some(family) = package_family()? {
        let mut buffer = [0_u16; 32768];
        let length = unsafe { GetSystemDirectoryW(buffer.as_mut_ptr(), buffer.len() as u32) };
        if length == 0 || length as usize >= buffer.len() {
            return Err(io::Error::last_os_error());
        }
        let system = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..length as usize]));
        let powershell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
        let arguments = format!(
            r#"-NoProfile -NonInteractive -WindowStyle Hidden -Command "& {{ $ErrorActionPreference = 'Stop'; Import-Module (Join-Path $PSHOME 'Modules\Appx\Appx.psd1'); $pkg = Get-AppxPackage -Name 'ViaBox' | Where-Object {{ $_.PackageFamilyName -eq '{family}' }} | Select-Object -First 1; if ($pkg.InstallLocation) {{ Start-Process -FilePath (Join-Path $pkg.InstallLocation 'viabox.exe') -ArgumentList '{STARTUP_ARGUMENT}' -WorkingDirectory $pkg.InstallLocation }} }}""#,
        );
        return Ok((powershell, arguments, system));
    }
    let executable = env::current_exe()?;
    let work_dir = executable
        .parent()
        .ok_or_else(|| io::Error::other("missing executable directory"))?
        .to_owned();
    Ok((executable, STARTUP_ARGUMENT.to_owned(), work_dir))
}

pub(crate) fn is_elevated() -> io::Result<bool> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0;
    let queried = unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenElevation,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    };
    if queried == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(elevation.TokenIsElevated != 0)
}

fn scheduler<T>(
    work: impl FnOnce(&ITaskFolder, &BSTR, &str) -> windows::core::Result<T>,
) -> Result<T, AppError> {
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let run = || -> windows::core::Result<T> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        let _apartment = Apartment;
        let service: ITaskService =
            unsafe { CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER) }?;
        let empty = VARIANT::default();
        unsafe { service.Connect(&empty, &empty, &empty, &empty)? };
        let user = unsafe { service.ConnectedUser()? }.to_string();
        let domain = unsafe { service.ConnectedDomain()? }.to_string();
        if user.is_empty() {
            return Err(Error::new(
                HRESULT(0x80004005_u32 as i32),
                "Task Scheduler returned an empty account",
            ));
        }
        let account = if domain.is_empty() || user.contains('\\') || user.contains('@') {
            user
        } else {
            format!("{domain}\\{user}")
        };
        let folder = unsafe { service.GetFolder(&BSTR::from("\\")) }?;
        let name = BSTR::from(task_name(&account));
        work(&folder, &name, &account)
    };
    run().map_err(|error| AppError::cause("error.autostart", error))
}

fn task_name(account: &str) -> String {
    let mut key = 0xcbf29ce484222325_u64;
    for byte in account.to_lowercase().bytes() {
        key ^= u64::from(byte);
        key = key.wrapping_mul(0x100000001b3);
    }
    format!("ViaBox.Logon.{key:016x}")
}

fn xml_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

fn task_xml(
    account: &str,
    executable: &Path,
    arguments: &str,
    work_dir: &Path,
    elevated: bool,
) -> String {
    let account = xml_text(account);
    let executable = xml_text(&executable.to_string_lossy());
    let work_dir = xml_text(&work_dir.to_string_lossy());
    let arguments = xml_text(arguments);
    let run_level = if elevated {
        "HighestAvailable"
    } else {
        "LeastPrivilege"
    };
    format!(
        r#"<?xml version="1.0"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{account}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="ViaBoxUser">
    <UserId>{account}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{run_level}</RunLevel>
  </Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <Enabled>true</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
  </Settings>
  <Actions Context="ViaBoxUser">
    <Exec><Command>{executable}</Command><Arguments>{arguments}</Arguments><WorkingDirectory>{work_dir}</WorkingDirectory></Exec>
  </Actions>
</Task>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_uses_current_interactive_account_and_escapes_paths() {
        let definition = task_xml(
            "PC\\A&B",
            Path::new(r"D:\A&B\viabox.exe"),
            STARTUP_ARGUMENT,
            Path::new(r"D:\A&B"),
            false,
        );
        assert_eq!(
            definition.matches("<UserId>PC\\A&amp;B</UserId>").count(),
            2
        );
        assert!(definition.contains(r"<Command>D:\A&amp;B\viabox.exe</Command>"));
        assert!(definition.contains("<LogonType>InteractiveToken</LogonType>"));
        assert!(definition.contains("<RunLevel>LeastPrivilege</RunLevel>"));
        assert!(definition.contains("<Arguments>--scheduled-logon</Arguments>"));
        assert!(definition.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
        assert_eq!(task_name("PC\\Alice"), task_name("pc\\alice"));
        assert_ne!(task_name("PC\\Alice"), task_name("PC\\Bob"));
        let elevated = task_xml("PC\\Alice", Path::new("exe"), "& arg", Path::new("."), true);
        assert!(elevated.contains("<RunLevel>HighestAvailable</RunLevel>"));
        assert!(elevated.contains("<Arguments>&amp; arg</Arguments>"));
    }
}
