use super::{PlatformProxy, ProxyAccess, Settings};
use serde::{Deserialize, Serialize};
use std::{env, io, net::SocketAddr, path::Path, process::Command};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Desktop {
    Gnome,
    Kde,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Snapshot {
    desktop: Desktop,
    values: Vec<Option<String>>,
}

// Set the mode last so a partially configured proxy never becomes active.
const GNOME: &[(&str, &str)] = &[
    ("org.gnome.system.proxy.http", "host"),
    ("org.gnome.system.proxy.http", "port"),
    ("org.gnome.system.proxy.http", "use-authentication"),
    ("org.gnome.system.proxy.https", "host"),
    ("org.gnome.system.proxy.https", "port"),
    ("org.gnome.system.proxy.socks", "host"),
    ("org.gnome.system.proxy.socks", "port"),
    ("org.gnome.system.proxy", "mode"),
];
const KDE: &[&str] = &["httpProxy", "httpsProxy", "socksProxy", "ProxyType"];
const MISSING: &str = "__viabox_missing_key__";

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "GNOME or KDE desktop proxy settings unavailable",
    )
}

fn run(program: &str, args: &[&str]) -> io::Result<String> {
    let output = Command::new(program)
        .args(args)
        .output()
        .map_err(|_| unsupported())?;

    if !output.status.success() {
        return Err(unsupported());
    }

    let text = String::from_utf8(output.stdout).map_err(io::Error::other)?;
    Ok(text.trim_end_matches('\n').to_owned())
}

fn kde(key: &str, write: Option<Option<&str>>) -> io::Result<Option<String>> {
    let version = if Path::new("/usr/bin/kreadconfig6").exists() {
        6
    } else {
        5
    };
    let mut args = vec![
        "--file",
        "kioslaverc",
        "--group",
        "Proxy Settings",
        "--key",
        key,
    ];

    if let Some(value) = write {
        match value {
            Some(value) => args.extend(["--", value]),
            None => args.push("--delete"),
        }

        run(&format!("/usr/bin/kwriteconfig{version}"), &args)?;
        return Ok(None);
    }

    args.extend(["--default", MISSING]);
    let value = run(&format!("/usr/bin/kreadconfig{version}"), &args)?;
    Ok((value != MISSING).then_some(value))
}

impl Desktop {
    fn current() -> io::Result<Self> {
        let session = env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        for desktop in session.split(':') {
            match desktop.to_ascii_lowercase().as_str() {
                "gnome" => return Ok(Self::Gnome),
                "kde" => return Ok(Self::Kde),
                _ => {}
            }
        }

        Err(unsupported())
    }

    fn read(self) -> io::Result<Snapshot> {
        let values = match self {
            Self::Gnome => {
                let dump = run(
                    "/usr/bin/gsettings",
                    &["list-recursively", "org.gnome.system.proxy"],
                )?;

                GNOME
                    .iter()
                    .map(|(schema, key)| {
                        let prefix = format!("{schema} {key} ");
                        dump.lines()
                            .find_map(|line| line.strip_prefix(&prefix))
                            .map(|value| Some(value.to_owned()))
                            .ok_or_else(unsupported)
                    })
                    .collect::<io::Result<Vec<_>>>()?
            }
            Self::Kde => KDE
                .iter()
                .map(|key| kde(key, None))
                .collect::<io::Result<Vec<_>>>()?,
        };

        Ok(Snapshot {
            desktop: self,
            values,
        })
    }

    fn notify(self) -> io::Result<()> {
        if self == Self::Kde {
            run(
                "/usr/bin/dbus-send",
                &[
                    "--session",
                    "--type=signal",
                    "/KIO/Scheduler",
                    "org.kde.KIO.Scheduler.reparseSlaveConfiguration",
                    "string:",
                ],
            )?;
        }

        Ok(())
    }
}

impl Snapshot {
    pub(super) fn managed(&self, address: SocketAddr) -> Self {
        let host = format!("'{}'", address.ip());
        let port = address.port().to_string();

        let values = match self.desktop {
            Desktop::Gnome => vec![
                host.clone(),
                port.clone(),
                "false".into(),
                host.clone(),
                port.clone(),
                host,
                port,
                "'manual'".into(),
            ],
            Desktop::Kde => vec![
                format!("http://{address}"),
                format!("http://{address}"),
                format!("socks://{address}"),
                "1".into(),
            ],
        };

        Self {
            desktop: self.desktop,
            values: values.into_iter().map(Some).collect(),
        }
    }

    fn write_key(&self, index: usize) -> io::Result<()> {
        let value = self.values[index].as_deref();

        match self.desktop {
            Desktop::Gnome => {
                let (schema, key) = GNOME[index];
                run(
                    "/usr/bin/gsettings",
                    &["set", schema, key, value.ok_or_else(unsupported)?],
                )?;
            }
            Desktop::Kde => {
                kde(KDE[index], Some(value))?;
            }
        }

        Ok(())
    }

    fn write(&self) -> io::Result<()> {
        if self.desktop != Desktop::current()? {
            return Err(unsupported());
        }

        let previous = self.desktop.read()?;
        if self.values.len() != previous.values.len() {
            return Err(io::Error::other("invalid desktop proxy snapshot"));
        }

        let mut written = Vec::new();
        let mut apply = || -> io::Result<()> {
            for index in 0..self.values.len() {
                if self.values[index] != previous.values[index] {
                    self.write_key(index)?;
                    written.push(index);
                }
            }

            self.desktop.notify()
        };

        if let Err(error) = apply() {
            for index in written.into_iter().rev() {
                previous.write_key(index)?;
            }

            self.desktop.notify()?;
            return Err(error);
        }

        Ok(())
    }
}

impl ProxyAccess for PlatformProxy {
    fn read(&self) -> io::Result<Settings> {
        Desktop::current()?.read().map(Settings::Desktop)
    }

    fn write(&self, settings: &Settings) -> io::Result<()> {
        match settings {
            Settings::Desktop(snapshot) => snapshot.write(),
            _ => Err(unsupported()),
        }
    }

    fn read_bypass(&self) -> io::Result<String> {
        match Desktop::current()? {
            Desktop::Gnome => {
                let raw = run(
                    "/usr/bin/gsettings",
                    &["get", "org.gnome.system.proxy", "ignore-hosts"],
                )?;
                decode_hosts(&raw)
            }
            Desktop::Kde => Ok(kde("NoProxyFor", None)?
                .unwrap_or_default()
                .replace(',', ";")),
        }
    }

    fn write_bypass(&self, bypass: &str) -> io::Result<()> {
        match Desktop::current()? {
            Desktop::Gnome => {
                let hosts: Vec<_> = bypass.split(';').filter(|s| !s.is_empty()).collect();
                let value = serde_json::to_string(&hosts).map_err(io::Error::other)?;
                run(
                    "/usr/bin/gsettings",
                    &["set", "org.gnome.system.proxy", "ignore-hosts", &value],
                )?;
            }
            Desktop::Kde => {
                kde("NoProxyFor", Some(Some(&bypass.replace(';', ","))))?;
                Desktop::Kde.notify()?;
            }
        }

        Ok(())
    }
}

fn decode_hosts(raw: &str) -> io::Result<String> {
    let raw = raw.strip_prefix("@as ").unwrap_or(raw);
    let items = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .ok_or_else(unsupported)?;
    if items.trim().is_empty() {
        return Ok(String::new());
    }

    let mut hosts = Vec::new();
    for item in items.split(',').map(str::trim) {
        let host = item
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .or_else(|| item.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
            .ok_or_else(unsupported)?;
        hosts.push(host);
    }

    Ok(hosts.join(";"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn desktop_values_cover_http_https_and_socks() {
        for desktop in [Desktop::Gnome, Desktop::Kde] {
            let settings = Snapshot {
                desktop,
                values: vec![],
            };
            let managed = settings.managed("127.0.0.1:7890".parse().unwrap());
            let count = if desktop == Desktop::Gnome {
                GNOME.len()
            } else {
                KDE.len()
            };

            assert_eq!(managed.values.len(), count);
            assert_eq!(
                managed
                    .values
                    .iter()
                    .flatten()
                    .filter(|s| s.contains("7890"))
                    .count(),
                3
            );
        }

        assert_eq!(decode_hosts("@as []").unwrap(), "");
        assert_eq!(
            decode_hosts("['localhost', '::1']").unwrap(),
            "localhost;::1"
        );
    }
}
