use crate::error::AppError;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn entry_path() -> io::Result<PathBuf> {
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))
        .ok_or_else(|| io::Error::other("Missing XDG configuration directory"))?;

    Ok(config.join("autostart/viabox.desktop"))
}

fn active(path: &Path) -> io::Result<bool> {
    match fs::read_to_string(path) {
        Ok(entry) => Ok(!entry.lines().any(|line| {
            matches!(
                line.trim(),
                "Hidden=true" | "X-GNOME-Autostart-enabled=false"
            )
        })),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn configure(path: &Path, exe: &Path, enabled: bool) -> io::Result<()> {
    if !enabled {
        return match fs::remove_file(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
    }

    let exe = exe
        .to_str()
        .filter(|s| !s.contains(['\r', '\n']))
        .ok_or_else(|| io::Error::other("Invalid executable path"))?;
    let mut command = String::new();

    for ch in exe.chars() {
        match ch {
            '%' => command.push('%'),
            '\\' => command.push_str("\\\\\\"),
            '"' | '$' | '`' => command.push_str("\\\\"),
            _ => {}
        }
        command.push(ch);
    }

    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("Missing parent directory"))?;
    fs::create_dir_all(directory)?;

    let entry = tempfile::NamedTempFile::new_in(directory)?;
    fs::write(
        entry.path(),
        format!(
            "[Desktop Entry]\nType=Application\nName=ViaBox\nExec=\"{command}\"\nTerminal=false\n"
        ),
    )?;
    entry.persist(path)?;

    Ok(())
}

pub(crate) fn enabled() -> Result<bool, AppError> {
    entry_path()
        .and_then(|path| active(&path))
        .map_err(|e| AppError::cause("error.linux_autostart", e))
}

pub(crate) fn set_enabled(enabled: bool) -> Result<(), AppError> {
    entry_path()
        .and_then(|path| configure(&path, &env::current_exe()?, enabled))
        .map_err(|e| AppError::cause("error.linux_autostart", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_entry_handles_spaces_and_field_codes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("autostart/viabox.desktop");
        let exe = Path::new("/opt/100% test/viabox");

        configure(&path, exe, true).unwrap();
        assert!(active(&path).unwrap());
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("Exec=\"/opt/100%% test/viabox\"")
        );

        configure(&path, exe, false).unwrap();
        assert!(!active(&path).unwrap());
    }
}
