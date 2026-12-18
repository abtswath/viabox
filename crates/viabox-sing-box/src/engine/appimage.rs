use std::{env, path::Path, time::Duration};

use tokio::process::Command;

use super::{Engine, EngineError, Launch, Prepared};

pub(super) const NO_AGENT: &str = "No authentication agent found";

pub(super) fn is_bundled(executable: &Path) -> bool {
    let Some(dir) = env::var_os("APPDIR") else {
        return false;
    };
    let Some(image) = env::var_os("APPIMAGE") else {
        return false;
    };

    matches_bundle(executable, Path::new(&dir), Path::new(&image))
}

fn matches_bundle(executable: &Path, dir: &Path, image: &Path) -> bool {
    dir.is_absolute() && image.is_absolute() && executable == dir.join("usr/bin/sing-box")
}

impl Prepared {
    pub(super) async fn start_appimage(
        &self,
        pkexec: &Path,
        sudo: &Path,
    ) -> Result<Engine, EngineError> {
        // At login the desktop may register its polkit agent after autostart.
        let mut delays = [1, 2, 4].into_iter();
        let mut attempts = 0;
        let failure = loop {
            attempts += 1;
            let mut command = Command::new(pkexec);
            command.args(["--disable-internal-agent", "--keep-cwd"]);
            let message = match self
                .launch(elevated(command, &self.executable), Launch::AppImagePkexec)
                .await
            {
                Err(EngineError::AppImageAuthorization(message)) => message,
                result => return result,
            };

            if message.contains(NO_AGENT)
                && let Some(delay) = delays.next()
            {
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }

            break format!("pkexec ({attempts} attempts): {message}");
        };

        // sudo consults its credential cache before invoking the configured askpass.
        let mut command = Command::new(sudo);
        command.args(["-A", "--"]);
        match self
            .launch(elevated(command, &self.executable), Launch::AppImageSudo)
            .await
        {
            Err(EngineError::AppImageAuthorization(message)) => Err(
                EngineError::AppImageAuthorization(format!("{failure}\nsudo: {message}")),
            ),
            result => result,
        }
    }
}

fn elevated(mut command: Command, executable: &Path) -> Command {
    // Return to the mounting user before accessing the FUSE mount or config.
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };
    command
        .arg("/usr/bin/setpriv")
        .arg(format!("--reuid={uid}"))
        .arg(format!("--regid={gid}"))
        .args([
            "--init-groups",
            "--inh-caps=-all,+net_admin",
            "--ambient-caps=-all,+net_admin",
            "--bounding-set=-all,+net_admin",
            "--no-new-privs",
            "--pdeathsig",
            "TERM",
            "--reset-env",
            "--",
        ])
        .arg(executable)
        .args(["run", "--disable-color", "-c"]);
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{EngineOptions, StartPermissions, prepare};
    use std::{fs, os::unix::fs::PermissionsExt};

    #[test]
    fn only_the_mounted_engine_uses_appimage_authorization() {
        let dir = Path::new("/tmp/.mount_viabox");
        let image = Path::new("/home/user/ViaBox.AppImage");
        let engine = dir.join("usr/bin/sing-box");

        assert!(matches_bundle(&engine, dir, image));
        assert!(!matches_bundle(&engine, dir, Path::new("relative")));
        assert!(!matches_bundle(
            Path::new("/opt/viabox/sing-box"),
            dir,
            image
        ));
        assert!(!matches_bundle(
            Path::new("/usr/lib/viabox/sing-box"),
            dir,
            image
        ));
    }

    fn mock_tool(path: &Path, status: i32, diagnostic: &str) {
        let script = format!(
            r#"#!/bin/sh
printf '%s\n' "$@" > "${{0##*/}}.args"
echo attempt >> "${{0##*/}}.calls"
echo '{diagnostic}' >&2
exit {status}
"#
        );
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[tokio::test]
    async fn sudo_only_follows_missing_or_unavailable_pkexec() {
        for (status, diagnostic, attempts, fallback) in [
            (None, "", 0, true),
            (Some(127), NO_AGENT, 4, true),
            (Some(127), "", 1, false),
            (Some(127), "Not authorized", 1, false),
            (Some(126), "Request dismissed", 1, false),
            (Some(1), "", 1, false),
        ] {
            let root = tempfile::tempdir().unwrap();
            let pkexec = root.path().join("pkexec");
            let sudo = root.path().join("sudo");
            if let Some(status) = status {
                mock_tool(&pkexec, status, diagnostic);
            }

            let options = EngineOptions {
                executable: root.path().join("fake sing-box"),
                work_dir: root.path().join("engine"),
                api_port: 0,
                api_secret: None,
            };
            fs::write(&options.executable, "").unwrap();
            let config = serde_json::json!({"inbounds": [{"type": "tun"}]});
            let prepared = prepare(&options, &config, StartPermissions { tun: true })
                .await
                .unwrap();
            if status.is_none() {
                let error = prepared.start_appimage(&pkexec, &sudo).await;
                assert!(matches!(error, Err(EngineError::AppImageAuthorization(_))));
            }

            mock_tool(&sudo, 127, "sudo: no askpass");
            let result = prepared.start_appimage(&pkexec, &sudo).await;
            let sudo_args = prepared.work_dir.join("sudo.args");

            if status.is_some() {
                let calls = fs::read_to_string(prepared.work_dir.join("pkexec.calls")).unwrap();
                assert_eq!(calls.lines().count(), attempts);
                let args = fs::read_to_string(prepared.work_dir.join("pkexec.args")).unwrap();
                assert!(
                    args.starts_with("--disable-internal-agent\n--keep-cwd\n/usr/bin/setpriv\n")
                );
            }

            assert_eq!(sudo_args.exists(), fallback);
            if fallback {
                assert!(matches!(result, Err(EngineError::AppImageAuthorization(_))));
                let args = fs::read_to_string(sudo_args).unwrap();
                assert!(args.starts_with("-A\n--\n/usr/bin/setpriv\n"));
                assert!(args.contains("--ambient-caps=-all,+net_admin\n"));
                assert!(args.contains("--bounding-set=-all,+net_admin\n"));
                assert!(args.contains("--no-new-privs\n"));
                assert!(args.ends_with(&format!(
                    "{}\nrun\n--disable-color\n-c\n{}\n",
                    prepared.executable.display(),
                    prepared.config_path.display()
                )));
                assert!(prepared.config_path.is_file());
            } else if matches!(status, Some(126 | 127)) {
                assert!(matches!(result, Err(EngineError::TunPermission(_))));
            } else {
                assert!(matches!(result, Err(EngineError::Process { .. })));
            }
        }
    }
}
