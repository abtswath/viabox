#![cfg(any(windows, target_os = "linux"))]

use std::{
    env, fs,
    net::{SocketAddr, TcpStream},
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use serde_json::json;
use viabox_sing_box::{EngineOptions, StartPermissions};

#[test]
#[ignore = "requires VIABOX_TEST_SING_BOX"]
fn parent_killed_stops_owned_sing_box() {
    let sandbox = tempfile::tempdir().unwrap();
    let ready = sandbox.path().join("ready");
    let mut parent = Command::new(env::current_exe().unwrap())
        .args(["--ignored", "--exact", "start_test_parent", "--nocapture"])
        .env("VIABOX_TEST_PARENT_READY", &ready)
        .env("VIABOX_TEST_ENGINE_DIR", sandbox.path().join("engine"))
        .stdin(Stdio::null())
        .spawn()
        .unwrap();
    let address = wait_until(Duration::from_secs(20), || {
        fs::read_to_string(&ready).ok()?.parse::<SocketAddr>().ok()
    });
    parent.kill().unwrap();
    parent.wait().unwrap();
    let address = address.expect("the test parent never started its loopback engine");
    assert!(address.ip().is_loopback());
    assert!(
        wait_until(Duration::from_secs(15), || {
            TcpStream::connect_timeout(&address, Duration::from_millis(100))
                .is_err()
                .then_some(())
        })
        .is_some(),
        "sing-box still accepts connections after its parent was killed"
    );
}

#[cfg(windows)]
#[test]
#[ignore = "requires VIABOX_TEST_SING_BOX"]
fn graceful_exit_with_and_without_an_inherited_console() {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Threading::{CREATE_NEW_CONSOLE, DETACHED_PROCESS};

    for flags in [DETACHED_PROCESS, CREATE_NEW_CONSOLE] {
        let sandbox = tempfile::tempdir().unwrap();
        let status = Command::new(env::current_exe().unwrap())
            .args(["--ignored", "--exact", "start_test_parent", "--nocapture"])
            .env("VIABOX_TEST_PARENT_READY", sandbox.path().join("ready"))
            .env("VIABOX_TEST_ENGINE_DIR", sandbox.path().join("engine"))
            .env("VIABOX_TEST_GRACEFUL_STOP", "1")
            .creation_flags(flags)
            .show_window(0)
            .status()
            .unwrap();
        assert!(status.success(), "engine stop failed with flags {flags:#x}");
    }
}

#[tokio::test]
#[ignore = "internal child of lifecycle tests"]
async fn start_test_parent() {
    let Some(ready) = env::var_os("VIABOX_TEST_PARENT_READY") else {
        return;
    };
    let mut engine = EngineOptions {
        executable: PathBuf::from(env::var_os("VIABOX_TEST_SING_BOX").unwrap()),
        work_dir: PathBuf::from(env::var_os("VIABOX_TEST_ENGINE_DIR").unwrap()),
        api_port: 0,
        api_secret: None,
    }
    .start(
        &json!({"outbounds":[{"type":"direct","tag":"direct"}],"route":{"final":"direct"}}),
        StartPermissions::default(),
    )
    .await
    .unwrap();
    if env::var_os("VIABOX_TEST_GRACEFUL_STOP").is_some() {
        let exit = engine.exit_events();
        engine.stop().await.unwrap();
        assert_eq!(exit.borrow().as_ref().unwrap().code, Some(0));
        return;
    }
    fs::write(ready, engine.address().to_string()).unwrap();
    tokio::time::sleep(Duration::from_secs(30)).await;
}

fn wait_until<T>(limit: Duration, mut probe: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + limit;
    while Instant::now() < deadline {
        if let Some(result) = probe() {
            return Some(result);
        }
        thread::sleep(Duration::from_millis(75));
    }
    None
}
