use std::{
    ffi::OsStr,
    io,
    net::{Ipv4Addr, SocketAddr, TcpListener},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    sync::Arc,
    time::Duration,
};

use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    sync::{oneshot, watch},
    time::{Instant, sleep, timeout},
};

use crate::{ApiClient, Version};

#[cfg(target_os = "linux")]
mod appimage;

const START_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
const API_TAG: &str = "viabox-api";

#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[cfg(target_os = "linux")]
    #[error("Linux TUN authorization failed: {0}")]
    TunPermission(String),
    #[cfg(target_os = "linux")]
    #[error("AppImage TUN authorization unavailable: {0}")]
    AppImageAuthorization(String),
    #[error("cannot listen on API port {port}: {source}")]
    ApiPort { port: u16, source: io::Error },
    #[error("failed to register the TUN firewall rule: {0}")]
    Firewall(#[source] io::Error),
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    Rpc(#[from] tonic::Status),
    #[error("invalid managed configuration: {0}")]
    Config(&'static str),
    #[error("sing-box {operation} failed: {message}")]
    Process {
        operation: &'static str,
        message: String,
    },
    #[error("sing-box {0} timed out")]
    Timeout(&'static str),
}

#[derive(Clone)]
pub struct EngineOptions {
    pub executable: PathBuf,
    pub work_dir: PathBuf,
    pub api_port: u16,
    pub api_secret: Option<String>,
}

#[derive(Clone, Copy, Default)]
pub struct StartPermissions {
    pub tun: bool,
}

#[derive(Clone, Debug)]
pub struct EngineExit {
    pub code: Option<i32>,
    pub success: bool,
    pub requested: bool,
    pub message: Option<String>,
}

pub struct Engine {
    api: ApiClient,
    version: Version,
    address: SocketAddr,
    epoch: String,
    started_at_ms: i64,
    stop: Option<oneshot::Sender<()>>,
    exit: watch::Receiver<Option<EngineExit>>,
}

impl EngineOptions {
    pub async fn check(&self, config: &Value) -> Result<(), EngineError> {
        prepare(self, config, StartPermissions { tun: true })
            .await?
            .check()
            .await
    }

    pub async fn start(
        &self,
        config: &Value,
        permissions: StartPermissions,
    ) -> Result<Engine, EngineError> {
        let prepared = prepare(self, config, permissions).await?;
        prepared.check().await?;
        #[cfg(windows)]
        crate::firewall::ensure_tun_rule(&prepared.executable, config)
            .await
            .map_err(EngineError::Firewall)?;
        let tun = config["inbounds"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["type"] == "tun"));

        prepared.start(self, tun).await
    }

    pub async fn check_rule_set(&self, input: &Path, binary: bool) -> Result<(), EngineError> {
        let output_dir = tempfile::tempdir_in(&self.work_dir)?;
        let executable = tokio::fs::canonicalize(&self.executable).await?;
        let input = tokio::fs::canonicalize(input).await?;
        let (command, file) = if binary {
            ("decompile", "validated.json")
        } else {
            ("compile", "validated.srs")
        };
        let output = timeout(
            START_TIMEOUT,
            check_command(&executable)
                .current_dir(&self.work_dir)
                .args(["rule-set", command, "--disable-color", "--output"])
                .arg(output_dir.path().join(file))
                .arg(input)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| EngineError::Timeout("check rule set"))??;
        if !output.status.success() {
            return Err(EngineError::Process {
                operation: "check rule set",
                message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }
        Ok(())
    }
}

impl Engine {
    pub fn api(&self) -> &ApiClient {
        &self.api
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    pub fn version(&self) -> &Version {
        &self.version
    }

    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn started_at_ms(&self) -> i64 {
        self.started_at_ms
    }

    pub fn exit_events(&self) -> watch::Receiver<Option<EngineExit>> {
        self.exit.clone()
    }

    pub fn is_running(&self) -> bool {
        self.exit.borrow().is_none()
    }

    pub async fn stop(&mut self) -> Result<(), EngineError> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        match timeout(
            STOP_TIMEOUT + Duration::from_secs(3),
            wait_exit(&mut self.exit),
        )
        .await
        {
            Ok(Some(exit)) if exit.success => Ok(()),
            Ok(Some(exit)) => Err(EngineError::Process {
                operation: "stop",
                message: exit
                    .message
                    .unwrap_or_else(|| format!("exit code {:?}", exit.code)),
            }),
            Ok(None) => Err(EngineError::Process {
                operation: "stop",
                message: "process monitor ended".into(),
            }),
            Err(_) => Err(EngineError::Timeout("stop")),
        }
    }
}

pub async fn wait_exit(exit: &mut watch::Receiver<Option<EngineExit>>) -> Option<EngineExit> {
    loop {
        if let Some(result) = exit.borrow_and_update().clone() {
            return Some(result);
        }
        exit.changed().await.ok()?;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Launch {
    Direct,
    Tun,
    #[cfg(target_os = "linux")]
    Helper,
    #[cfg(target_os = "linux")]
    AppImagePkexec,
    #[cfg(target_os = "linux")]
    AppImageSudo,
}

struct Prepared {
    executable: PathBuf,
    work_dir: PathBuf,
    address: SocketAddr,
    secret: String,
    config_path: PathBuf,
    // Keep the same config alive across authorization attempts and until the engine exits.
    files: Arc<TempDir>,
}

async fn prepare(
    options: &EngineOptions,
    config: &Value,
    permissions: StartPermissions,
) -> Result<Prepared, EngineError> {
    let mut config = config.clone();
    let root = config
        .as_object_mut()
        .ok_or(EngineError::Config("expected a JSON object"))?;
    if let Some(inbounds) = root.get("inbounds").and_then(Value::as_array) {
        for inbound in inbounds {
            if inbound["type"] == "tun" && !permissions.tun {
                return Err(EngineError::Config("TUN needs explicit start permission"));
            }
            if inbound["set_system_proxy"] == true {
                return Err(EngineError::Config(
                    "system proxy must be controlled by Viabox",
                ));
            }
        }
    }
    let services = root
        .entry("services")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or(EngineError::Config("services must be an array"))?;
    if services
        .iter()
        .any(|service| service["type"] == "api" || service["tag"] == API_TAG)
    {
        return Err(EngineError::Config("the native API service is reserved"));
    }
    let address = if options.api_port == 0 {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?.local_addr()?
    } else {
        SocketAddr::from((Ipv4Addr::LOCALHOST, options.api_port))
    };
    let secret = options
        .api_secret
        .as_ref()
        .filter(|secret| !secret.is_empty())
        .cloned()
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string());
    if !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(EngineError::Config(
            "API secret must contain printable ASCII without spaces",
        ));
    }
    services.push(json!({
        "type": "api", "tag": API_TAG,
        "listen": "127.0.0.1", "listen_port": address.port(),
        "secret": secret, "dashboard": false,
    }));

    tokio::fs::create_dir_all(&options.work_dir).await?;
    let work_dir = tokio::fs::canonicalize(&options.work_dir).await?;
    let executable = tokio::fs::canonicalize(&options.executable).await?;
    let mut instance = tempfile::Builder::new();
    instance.prefix("instance-");
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        instance.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let files = instance.tempdir_in(&work_dir)?;
    let config_path = files.path().join("config.json");
    tokio::fs::write(&config_path, serde_json::to_vec_pretty(&config)?).await?;
    Ok(Prepared {
        executable,
        work_dir,
        address,
        secret,
        config_path,
        files: Arc::new(files),
    })
}

#[cfg(all(test, target_os = "linux"))]
#[tokio::test]
async fn tun_config_is_in_a_private_instance_directory() {
    use std::os::unix::fs::PermissionsExt;

    let data = tempfile::tempdir().unwrap();
    let options = EngineOptions {
        executable: std::env::current_exe().unwrap(),
        work_dir: data.path().join("engine"),
        api_port: 0,
        api_secret: None,
    };
    let config = json!({"inbounds": [{"type": "tun"}]});
    let prepared = prepare(&options, &config, StartPermissions { tun: true })
        .await
        .unwrap();
    let directory = prepared.config_path.parent().unwrap();
    assert_eq!(directory.parent(), Some(prepared.work_dir.as_path()));
    assert!(
        directory
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("instance-")
    );
    assert_eq!(
        directory.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
}

impl Prepared {
    async fn check(&self) -> Result<(), EngineError> {
        let output = timeout(
            START_TIMEOUT,
            check_command(&self.executable)
                .current_dir(&self.work_dir)
                .args([
                    OsStr::new("check"),
                    OsStr::new("--disable-color"),
                    OsStr::new("-c"),
                    self.config_path.as_os_str(),
                ])
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| EngineError::Timeout("check"))??;
        if !output.status.success() {
            let message = String::from_utf8_lossy(&output.stderr);
            return Err(EngineError::Process {
                operation: "check",
                message: message.trim().replace(&self.secret, "<redacted>"),
            });
        }
        Ok(())
    }

    async fn start(self, options: &EngineOptions, tun: bool) -> Result<Engine, EngineError> {
        if options.api_port != 0 {
            TcpListener::bind(self.address).map_err(|source| EngineError::ApiPort {
                port: self.address.port(),
                source,
            })?;
        }

        #[cfg(target_os = "linux")]
        if tun && self.executable == Path::new("/usr/lib/viabox/sing-box") {
            let mut command = Command::new("/usr/bin/pkexec");
            command.args([
                "--disable-internal-agent",
                "--keep-cwd",
                "/usr/lib/viabox/viabox-tun",
            ]);
            command.arg(std::process::id().to_string());
            return self.launch(command, Launch::Helper).await;
        }

        #[cfg(target_os = "linux")]
        if tun && appimage::is_bundled(&self.executable) {
            return self
                .start_appimage(Path::new("/usr/bin/pkexec"), Path::new("/usr/bin/sudo"))
                .await;
        }

        let mut command = Command::new(&self.executable);
        command.args(["run", "--disable-color", "-c"]);
        self.launch(command, if tun { Launch::Tun } else { Launch::Direct })
            .await
    }

    async fn launch(&self, mut command: Command, mode: Launch) -> Result<Engine, EngineError> {
        let api = ApiClient::new(self.address, &self.secret)?;
        let epoch = uuid::Uuid::new_v4().to_string();
        let authorize = !matches!(mode, Launch::Direct | Launch::Tun);

        command
            .arg(&self.config_path)
            .current_dir(&self.work_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(target_os = "linux")]
        bind_to_parent(&mut command);
        #[cfg(windows)]
        let job = crate::windows_process::Job::prepare(&mut command)?;
        let mut child = command.spawn().map_err(|error| {
            #[cfg(target_os = "linux")]
            if matches!(mode, Launch::AppImagePkexec | Launch::AppImageSudo)
                && matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                )
            {
                return EngineError::AppImageAuthorization(error.to_string());
            }

            #[cfg(target_os = "linux")]
            if authorize {
                return EngineError::TunPermission(error.to_string());
            }

            EngineError::Io(error)
        })?;
        #[cfg(windows)]
        if let Err(error) = job.attach(&child) {
            let _ = child.kill().await;
            return Err(error.into());
        }
        let stderr = child.stderr.take().expect("stderr is piped");
        let stderr_task = tokio::spawn(stderr_tail(stderr));
        let (stop, stop_rx) = oneshot::channel();
        let (exit_tx, mut exit) = watch::channel(None);
        let files = Arc::clone(&self.files);
        let secret = self.secret.clone();
        tokio::spawn(async move {
            #[cfg(windows)]
            let _job = job;
            let mut requested = false;
            let result = supervise(child, stop_rx, &mut requested).await;
            let mut exit = match result {
                Ok(status) => EngineExit {
                    requested,
                    code: status.code(),
                    success: status.success(),
                    message: None,
                },
                Err(error) => EngineExit {
                    requested,
                    code: None,
                    success: false,
                    message: Some(error.to_string()),
                },
            };
            if let Ok(Ok(stderr)) = timeout(Duration::from_secs(1), stderr_task).await
                && !exit.success
            {
                let diagnostic = stderr
                    .lines()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n")
                    .replace(&secret, "<redacted>");
                if !diagnostic.is_empty() {
                    exit.message = Some(match exit.message {
                        Some(error) => format!("{error}\n{diagnostic}"),
                        None => diagnostic,
                    });
                }
            }
            exit_tx.send_replace(Some(exit));
            drop(files);
        });
        let deadline = Instant::now()
            + if authorize {
                Duration::from_secs(120)
            } else {
                START_TIMEOUT
            };
        let startup = async {
            loop {
                if let Ok(version) = api.version().await {
                    let started_at_ms = api.started_at().await?;
                    return Ok::<_, EngineError>((version, started_at_ms));
                }
                sleep(Duration::from_millis(75)).await;
            }
        };
        let (version, started_at_ms) = tokio::select! {
            result = timeout(deadline.saturating_duration_since(Instant::now()), startup) => {
                match result {
                    Ok(Ok(ready)) => ready,
                    failure => {
                        let _ = stop.send(());
                        let _ = timeout(STOP_TIMEOUT, wait_exit(&mut exit)).await;
                        return match failure {
                            Ok(Err(error)) => Err(error),
                            _ => Err(EngineError::Timeout("start")),
                        };
                    }
                }
            }
            ended = wait_exit(&mut exit) => {
                #[cfg(target_os = "linux")]
                let code = ended.as_ref().and_then(|exit| exit.code);

                let message = ended.and_then(|exit| exit.message.or_else(|| Some(format!("exit code {:?}", exit.code))));
                let message = message.unwrap_or_else(|| "process monitor ended".into());

                #[cfg(target_os = "linux")]
                if (mode == Launch::AppImagePkexec && code == Some(127) && message.contains(appimage::NO_AGENT))
                    || (mode == Launch::AppImageSudo && (matches!(code, Some(126 | 127)) || message.starts_with("sudo:")))
                {
                    let detail = match code {
                        Some(code) => format!("exit {code}: {message}"),
                        None => message,
                    };
                    return Err(EngineError::AppImageAuthorization(detail));
                }

                #[cfg(target_os = "linux")]
                let denied = (authorize && matches!(code, Some(126 | 127)))
                    || message.contains("permission denied")
                    || message.contains("operation not permitted");

                #[cfg(target_os = "linux")]
                if mode != Launch::Direct && denied
                {
                    if mode == Launch::AppImagePkexec && let Some(code) = code {
                        return Err(EngineError::TunPermission(format!("pkexec exit {code}: {message}")));
                    }

                    return Err(EngineError::TunPermission(message));
                }

                return Err(EngineError::Process { operation: "start", message });
            }
        };
        Ok(Engine {
            api,
            version,
            address: self.address,
            started_at_ms,
            epoch,
            stop: Some(stop),
            exit,
        })
    }
}

fn check_command(executable: &Path) -> Command {
    let mut command = Command::new(executable);
    command.stdin(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    command
}

#[cfg(target_os = "linux")]
fn bind_to_parent(command: &mut Command) {
    let parent = std::process::id();
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

async fn supervise(
    mut child: Child,
    stop: oneshot::Receiver<()>,
    requested: &mut bool,
) -> Result<ExitStatus, EngineError> {
    tokio::select! {
        result = child.wait() => Ok(result?),
        _ = stop => {
            *requested = true;

            if let Err(error) = request_stop(&mut child) {
                if let Some(status) = child.try_wait()? {
                    return Ok(status);
                }
                child.kill().await?;
                return Err(error.into());
            }
            match timeout(STOP_TIMEOUT, child.wait()).await {
                Ok(result) => Ok(result?),
                Err(_) => {
                    child.kill().await?;
                    Err(EngineError::Timeout("graceful stop"))
                }
            }
        }
    }
}

async fn stderr_tail(mut stderr: tokio::process::ChildStderr) -> String {
    const LIMIT: usize = 16_384;
    let mut tail = Vec::with_capacity(LIMIT);
    let mut chunk = [0; 4096];
    while let Ok(read) = stderr.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        let discard = (tail.len() + read).saturating_sub(LIMIT);
        tail.drain(..discard);
        tail.extend_from_slice(&chunk[..read]);
    }
    String::from_utf8_lossy(&tail).into_owned()
}

#[cfg(unix)]
fn request_stop(child: &mut Child) -> io::Result<()> {
    let Some(id) = child.id() else {
        return Ok(());
    };
    if unsafe { libc::kill(id as libc::pid_t, libc::SIGTERM) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(windows)]
use crate::windows_process::request_stop;

#[cfg(not(any(unix, windows)))]
fn request_stop(child: &mut Child) -> io::Result<()> {
    child.start_kill()
}
