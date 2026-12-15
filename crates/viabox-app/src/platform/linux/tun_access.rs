use crate::error::AppError;
use std::{io, process::Stdio, time::Duration};
use tokio::{process::Command, time::sleep};

const HELPER: &str = "/usr/lib/viabox/viabox-tun-access";

fn process_subject(stat: &str, uid: u32) -> io::Result<String> {
    // The executable name in field 2 may itself contain spaces or parentheses.
    let (process, fields) = stat
        .rsplit_once(')')
        .ok_or_else(|| io::Error::other("Invalid process information"))?;
    let pid = process
        .split_once(' ')
        .and_then(|(pid, _)| pid.parse::<u32>().ok());
    let start = fields
        .split_whitespace()
        .nth(19)
        .and_then(|s| s.parse::<u64>().ok());
    match (pid, start) {
        (Some(pid), Some(start)) => Ok(format!("{pid},{start},{uid}")),
        _ => Err(io::Error::other("Invalid process identity")),
    }
}

async fn saved(subject: &str) -> io::Result<bool> {
    // A separate action distinguishes persistent access from auth_admin_keep.
    let status = Command::new("/usr/bin/pkcheck")
        .args(["--action-id", "com.viabox.tun.saved", "--process", subject])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?
        .status;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(io::Error::other(format!("pkcheck: {status}"))),
    }
}

pub(crate) async fn authorization(change: Option<bool>) -> Result<bool, AppError> {
    let check_error = |e| AppError::cause("backend.tun_check", e);
    let stat = tokio::fs::read_to_string("/proc/self/stat")
        .await
        .map_err(check_error)?;
    let subject = process_subject(&stat, unsafe { libc::getuid() }).map_err(check_error)?;
    let Some(enable) = change else {
        return saved(&subject).await.map_err(check_error);
    };

    let status = Command::new("/usr/bin/pkexec")
        .args([
            "--disable-internal-agent",
            HELPER,
            if enable { "grant" } else { "revoke" },
        ])
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .status()
        .await
        .map_err(|e| AppError::cause("app.request_failed", e))?;
    if !status.success() {
        return Err(AppError::cause("app.request_failed", status));
    }

    // polkit reloads rules asynchronously. Wait before starting the engine.
    for _ in 0..30 {
        if saved(&subject).await.map_err(check_error)? == enable {
            return Ok(enable);
        }
        sleep(Duration::from_millis(100)).await;
    }
    Err(AppError::key("backend.tun_access_pending"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkcheck_subject_includes_the_start_time_and_uid() {
        let stat = "42 (Via ) Box) S 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20 21 76543 23";
        assert_eq!(process_subject(stat, 1000).unwrap(), "42,76543,1000");
        assert!(process_subject("42 (viabox) S", 1000).is_err());
    }
}
