use std::{
    io,
    mem::size_of,
    os::windows::{
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    ptr::null,
    sync::Mutex,
};

use tokio::process::{Child, Command};
use windows_sys::Win32::System::{
    Console::{
        AttachConsole, CTRL_BREAK_EVENT, FreeConsole, GenerateConsoleCtrlEvent,
        GetConsoleProcessList,
    },
    JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    },
    Threading::CREATE_NEW_PROCESS_GROUP,
};

pub(crate) struct Job(OwnedHandle);

impl Job {
    pub(crate) fn prepare(command: &mut Command) -> io::Result<Self> {
        command
            .as_std_mut()
            .creation_flags(CREATE_NEW_PROCESS_GROUP)
            .show_window(0);
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = unsafe { OwnedHandle::from_raw_handle(handle) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let configured = unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if configured == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(job))
    }

    pub(crate) fn attach(&self, child: &Child) -> io::Result<()> {
        let handle = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("sing-box already exited"))?;
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), handle) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

pub(crate) fn request_stop(child: &mut Child) -> io::Result<()> {
    let Some(pid) = child.id() else {
        return Ok(());
    };
    static CONSOLE: Mutex<()> = Mutex::new(());
    let _lock = CONSOLE.lock().unwrap_or_else(|e| e.into_inner());
    let mut first = 0;
    let attach = unsafe { GetConsoleProcessList(&mut first, 1) } == 0;
    if attach && unsafe { AttachConsole(pid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let sent = unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
    let result = if sent == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    };
    if attach {
        unsafe { FreeConsole() };
    }
    result
}
