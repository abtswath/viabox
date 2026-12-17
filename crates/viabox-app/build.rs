use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=locales");
    println!("cargo:rerun-if-changed=src");
    build_info();

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    println!("cargo:rerun-if-env-changed=RC");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo did not set OUT_DIR"));
    let manifest = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR").expect("Cargo did not set CARGO_MANIFEST_DIR"),
    );
    let icon = manifest
        .join("../../assets/icon.ico")
        .canonicalize()
        .expect("could not find the ViaBox icon");
    let icon_path = icon.to_string_lossy();
    let icon_path = icon_path
        .strip_prefix(r"\\?\")
        .unwrap_or(&icon_path)
        .replace('\\', "/");
    let script = out.join("viabox-icon.rc");
    fs::write(&script, format!("1 ICON \"{icon_path}\"\n"))
        .expect("could not write the ViaBox resource script");

    let mut command;
    let resource;
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("gnu") {
        resource = out.join("viabox-icon.o");
        let compiler = env::var_os("RC").unwrap_or_else(|| "windres".into());
        command = Command::new(compiler);
        command
            .args(["-O", "coff", "-i"])
            .arg(&script)
            .arg("-o")
            .arg(&resource);
    } else {
        resource = out.join("viabox-icon.res");
        command = Command::new(resource_compiler());
        command.args(["/nologo", "/fo"]).arg(&resource).arg(&script);
    }

    let status = command
        .status()
        .expect("could not start the Windows resource compiler");
    assert!(status.success(), "failed to compile the ViaBox icon");
    println!("cargo:rustc-link-arg-bin=viabox={}", resource.display());
}

fn build_info() {
    let target = env::var("TARGET").expect("Cargo did not set TARGET");
    let date = chrono::Utc::now().date_naive();
    println!("cargo:rustc-env=VIABOX_BUILD_TARGET={target}");
    println!("cargo:rustc-env=VIABOX_BUILD_DATE={date}");

    // HEAD changes on checkout, but a commit on the same branch updates its ref.
    if let Some(head) = git(&["rev-parse", "--git-path", "HEAD"]) {
        println!("cargo:rerun-if-changed={head}");
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"])
            && let Some(path) = git(&["rev-parse", "--git-path", &branch])
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }

    if let Some(commit) = git(&["rev-parse", "--short=12", "--verify", "HEAD"]) {
        println!("cargo:rustc-env=VIABOX_COMMIT={commit}");
    }
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }

    Some(String::from_utf8(output.stdout).ok()?.trim().to_owned())
}

fn resource_compiler() -> PathBuf {
    if let Some(path) = env::var_os("RC") {
        return path.into();
    }

    let host = match env::consts::ARCH {
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => "x64",
    };
    let sdk = env::var_os("WindowsSdkDir").map(PathBuf::from).or_else(|| {
        env::var_os("ProgramFiles(x86)").map(|root| PathBuf::from(root).join("Windows Kits/10"))
    });
    if let Some(sdk) = sdk {
        if let Ok(versions) = fs::read_dir(sdk.join("bin")) {
            if let Some(path) = versions
                .flatten()
                .map(|entry| entry.path().join(host).join("rc.exe"))
                .filter(|path| path.is_file())
                .max()
            {
                return path;
            }
        }
    }
    "rc.exe".into()
}
