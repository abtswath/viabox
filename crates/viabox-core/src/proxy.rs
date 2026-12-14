use std::{fs, io, net::SocketAddr, path::PathBuf};

use serde::{Deserialize, Serialize};

use crate::sources::atomic_write;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemProxyState {
    Unavailable,
    Inactive,
    Managed,
    RecoveryPending,
    ChangedExternally,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum Settings {
    WinInet {
        flags: u32,
        server: String,
        pac_url: String,
    },
    #[cfg(target_os = "linux")]
    Desktop(linux::Snapshot),
}

impl Settings {
    fn managed(&self, address: SocketAddr) -> Self {
        match self {
            Self::WinInet { pac_url, .. } => Self::WinInet {
                flags: 3, // PROXY_TYPE_DIRECT | PROXY_TYPE_PROXY
                server: address.to_string(),
                pac_url: pac_url.clone(),
            },
            #[cfg(target_os = "linux")]
            Self::Desktop(settings) => Self::Desktop(settings.managed(address)),
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Lease {
    epoch: String,
    previous: Settings,
    installed: Settings,
}

trait ProxyAccess: Send {
    fn read(&self) -> io::Result<Settings>;
    fn write(&self, settings: &Settings) -> io::Result<()>;
    fn read_bypass(&self) -> io::Result<String>;
    fn write_bypass(&self, bypass: &str) -> io::Result<()>;
}

pub(crate) struct ProxyController {
    session_ending: bool,
    journal: PathBuf,
    access: Box<dyn ProxyAccess>,
}

impl ProxyController {
    pub(crate) fn new(journal: PathBuf) -> Self {
        Self {
            session_ending: false,
            journal,
            access: Box::new(PlatformProxy),
        }
    }

    pub(crate) fn state(&self, epoch: Option<&str>) -> io::Result<SystemProxyState> {
        if !cfg!(any(windows, target_os = "linux")) {
            return Ok(SystemProxyState::Unavailable);
        }
        let Some(lease) = self.read_lease()? else {
            return Ok(SystemProxyState::Inactive);
        };
        if epoch != Some(lease.epoch.as_str()) {
            return Ok(SystemProxyState::RecoveryPending);
        }
        if self.access.read()? == lease.installed {
            Ok(SystemProxyState::Managed)
        } else {
            Ok(SystemProxyState::ChangedExternally)
        }
    }

    pub(crate) fn bypass(&self) -> io::Result<String> {
        self.access.read_bypass()
    }

    pub(crate) fn set_bypass(&self, bypass: &str) -> io::Result<String> {
        if bypass.contains(['\0', '\r', '\n']) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "proxy bypass entries must be separated by semicolons on a single line",
            ));
        }
        let bypass = bypass
            .split(';')
            .map(str::trim)
            .filter(|pattern| !pattern.is_empty())
            .collect::<Vec<_>>()
            .join(";");
        let current = self.bypass()?;
        if current == bypass {
            return Ok(current);
        }
        self.access.write_bypass(&bypass)?;
        let saved = self.bypass()?;
        if saved != bypass {
            return Err(io::Error::other(
                "The system did not retain the requested proxy bypass list",
            ));
        }
        Ok(saved)
    }

    #[cfg(any(windows, test))]
    pub(crate) fn end_session(&mut self) -> io::Result<()> {
        self.session_ending = true;
        self.restore(None)?;
        Ok(())
    }

    pub(crate) fn enable(&self, epoch: &str, address: SocketAddr) -> io::Result<()> {
        if self.session_ending {
            return Err(io::Error::other("Windows session is ending"));
        }

        if let Some(lease) = self.read_lease()? {
            let current = self.access.read()?;
            if lease.epoch == epoch
                && current == lease.installed
                && lease.installed == lease.previous.managed(address)
            {
                return Ok(());
            }
            self.restore(None)?;
        }
        let previous = self.access.read()?;
        let installed = previous.managed(address);
        let lease = Lease {
            epoch: epoch.into(),
            previous,
            installed,
        };
        let data = serde_json::to_vec(&lease).map_err(io::Error::other)?;
        atomic_write(&self.journal, &data)?;
        if let Err(error) = self.access.write(&lease.installed) {
            if let Err(recovery) = self.restore(Some(epoch)) {
                return Err(io::Error::other(format!(
                    "{error}; proxy restoration failed: {recovery}"
                )));
            }
            return Err(error);
        }
        if self.access.read()? != lease.installed {
            self.restore(Some(epoch))?;
            return Err(io::Error::other(
                "The system did not retain the requested proxy settings",
            ));
        }
        Ok(())
    }

    pub(crate) fn restore(&self, epoch: Option<&str>) -> io::Result<SystemProxyState> {
        let Some(lease) = self.read_lease()? else {
            return Ok(SystemProxyState::Inactive);
        };
        if epoch.is_some_and(|epoch| epoch != lease.epoch) {
            return Ok(SystemProxyState::RecoveryPending);
        }
        let current = self.access.read()?;
        let state = if current == lease.installed {
            self.access.write(&lease.previous)?;
            if self.access.read()? != lease.previous {
                return Err(io::Error::other(
                    "The system did not restore the previous proxy settings",
                ));
            }
            SystemProxyState::Inactive
        } else if current == lease.previous {
            SystemProxyState::Inactive
        } else {
            SystemProxyState::ChangedExternally
        };
        fs::remove_file(&self.journal)?;
        Ok(state)
    }

    fn read_lease(&self) -> io::Result<Option<Lease>> {
        match fs::read(&self.journal) {
            Ok(data) => serde_json::from_slice(&data)
                .map(Some)
                .map_err(io::Error::other),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

struct PlatformProxy;

#[cfg(target_os = "linux")]
mod linux;

#[cfg(not(any(windows, target_os = "linux")))]
impl ProxyAccess for PlatformProxy {
    fn read(&self) -> io::Result<Settings> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "system proxy is supported on Windows only",
        ))
    }

    fn write(&self, _: &Settings) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "system proxy is supported on Windows only",
        ))
    }

    fn read_bypass(&self) -> io::Result<String> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "system proxy is supported on Windows only",
        ))
    }

    fn write_bypass(&self, _: &str) -> io::Result<()> {
        self.read_bypass().map(|_| ())
    }
}

#[cfg(windows)]
mod windows {
    use std::{
        io,
        mem::size_of,
        ptr::{null, null_mut},
    };

    use windows_sys::Win32::{
        Foundation::GlobalFree,
        Networking::WinInet::{
            INTERNET_OPTION_PER_CONNECTION_OPTION, INTERNET_OPTION_REFRESH,
            INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_PER_CONN_AUTOCONFIG_URL,
            INTERNET_PER_CONN_FLAGS, INTERNET_PER_CONN_OPTION_LISTW, INTERNET_PER_CONN_OPTIONW,
            INTERNET_PER_CONN_OPTIONW_0, INTERNET_PER_CONN_PROXY_BYPASS,
            INTERNET_PER_CONN_PROXY_SERVER, InternetQueryOptionW, InternetSetOptionW,
        },
    };

    use super::{PlatformProxy, ProxyAccess, Settings};

    fn list(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> INTERNET_PER_CONN_OPTION_LISTW {
        INTERNET_PER_CONN_OPTION_LISTW {
            dwSize: size_of::<INTERNET_PER_CONN_OPTION_LISTW>() as u32,
            pszConnection: null_mut(),
            dwOptionCount: options.len() as u32,
            dwOptionError: 0,
            pOptions: options.as_mut_ptr(),
        }
    }

    fn take_string(value: *mut u16) -> String {
        if value.is_null() {
            return String::new();
        }
        let mut len = 0;
        unsafe {
            while *value.add(len) != 0 {
                len += 1;
            }
            let result = String::from_utf16_lossy(std::slice::from_raw_parts(value, len));
            GlobalFree(value.cast());
            result
        }
    }

    fn refresh() -> io::Result<()> {
        for option in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
            if unsafe { InternetSetOptionW(null(), option, null(), 0) } == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn query_options(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> io::Result<()> {
        let mut list = list(options);
        let mut length = list.dwSize;
        if unsafe {
            InternetQueryOptionW(
                null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                (&mut list as *mut INTERNET_PER_CONN_OPTION_LISTW).cast(),
                &mut length,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn set_options(options: &mut [INTERNET_PER_CONN_OPTIONW]) -> io::Result<()> {
        let list = list(options);
        if unsafe {
            InternetSetOptionW(
                null(),
                INTERNET_OPTION_PER_CONNECTION_OPTION,
                (&list as *const INTERNET_PER_CONN_OPTION_LISTW).cast(),
                list.dwSize,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        refresh()
    }

    fn wide(value: &str) -> Vec<u16> {
        value.encode_utf16().chain(Some(0)).collect()
    }

    impl ProxyAccess for PlatformProxy {
        fn read(&self) -> io::Result<Settings> {
            let mut options = [
                INTERNET_PER_CONN_FLAGS,
                INTERNET_PER_CONN_PROXY_SERVER,
                INTERNET_PER_CONN_AUTOCONFIG_URL,
            ]
            .map(|option| INTERNET_PER_CONN_OPTIONW {
                dwOption: option,
                ..Default::default()
            });
            let queried = query_options(&mut options);
            let result = unsafe {
                Settings::WinInet {
                    flags: options[0].Value.dwValue,
                    server: take_string(options[1].Value.pszValue),
                    pac_url: take_string(options[2].Value.pszValue),
                }
            };
            queried.map(|()| result)
        }

        fn write(&self, settings: &Settings) -> io::Result<()> {
            let Settings::WinInet {
                flags,
                server,
                pac_url,
            } = settings;
            let mut server = wide(server);
            let mut pac = wide(pac_url);
            let mut options = [
                INTERNET_PER_CONN_OPTIONW {
                    dwOption: INTERNET_PER_CONN_FLAGS,
                    Value: INTERNET_PER_CONN_OPTIONW_0 { dwValue: *flags },
                },
                INTERNET_PER_CONN_OPTIONW {
                    dwOption: INTERNET_PER_CONN_PROXY_SERVER,
                    Value: INTERNET_PER_CONN_OPTIONW_0 {
                        pszValue: server.as_mut_ptr(),
                    },
                },
                INTERNET_PER_CONN_OPTIONW {
                    dwOption: INTERNET_PER_CONN_AUTOCONFIG_URL,
                    Value: INTERNET_PER_CONN_OPTIONW_0 {
                        pszValue: pac.as_mut_ptr(),
                    },
                },
            ];
            set_options(&mut options)
        }

        fn read_bypass(&self) -> io::Result<String> {
            let mut options = [INTERNET_PER_CONN_OPTIONW {
                dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
                ..Default::default()
            }];
            let queried = query_options(&mut options);
            let bypass = unsafe { take_string(options[0].Value.pszValue) };
            queried.map(|()| bypass)
        }

        fn write_bypass(&self, bypass: &str) -> io::Result<()> {
            let mut bypass = wide(bypass);
            set_options(&mut [INTERNET_PER_CONN_OPTIONW {
                dwOption: INTERNET_PER_CONN_PROXY_BYPASS,
                Value: INTERNET_PER_CONN_OPTIONW_0 {
                    pszValue: bypass.as_mut_ptr(),
                },
            }])
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use super::*;

    struct Fake(Arc<Mutex<Settings>>, Arc<Mutex<String>>);

    impl ProxyAccess for Fake {
        fn read(&self) -> io::Result<Settings> {
            Ok(self.0.lock().unwrap().clone())
        }

        fn write(&self, settings: &Settings) -> io::Result<()> {
            *self.0.lock().unwrap() = settings.clone();
            Ok(())
        }

        fn read_bypass(&self) -> io::Result<String> {
            Ok(self.1.lock().unwrap().clone())
        }

        fn write_bypass(&self, bypass: &str) -> io::Result<()> {
            *self.1.lock().unwrap() = bypass.into();
            Ok(())
        }
    }

    #[test]
    fn restores_only_its_own_proxy() {
        let directory = tempfile::tempdir().unwrap();
        let previous = Settings::WinInet {
            flags: 5,
            server: "existing:80".into(),
            pac_url: "http://example.test/proxy.pac".into(),
        };
        let state = Arc::new(Mutex::new(previous.clone()));
        let bypass = Arc::new(Mutex::new("<local>".into()));
        let proxy = ProxyController {
            session_ending: false,
            journal: directory.path().join("proxy.json"),
            access: Box::new(Fake(state.clone(), bypass.clone())),
        };
        let address = "127.0.0.1:34567".parse().unwrap();
        assert_eq!(proxy.bypass().unwrap(), "<local>");
        assert_eq!(
            proxy.set_bypass(" localhost; *.local;<local>").unwrap(),
            "localhost;*.local;<local>"
        );
        assert!(proxy.set_bypass("localhost\n*.local").is_err());
        assert_eq!(*state.lock().unwrap(), previous);

        proxy.enable("one", address).unwrap();
        assert_eq!(proxy.bypass().unwrap(), "localhost;*.local;<local>");
        *bypass.lock().unwrap() = "updated.example;<local>".into();
        #[cfg(windows)]
        assert_eq!(proxy.state(Some("one")).unwrap(), SystemProxyState::Managed);
        assert_eq!(
            proxy.restore(Some("other")).unwrap(),
            SystemProxyState::RecoveryPending
        );
        assert_eq!(
            proxy.restore(Some("one")).unwrap(),
            SystemProxyState::Inactive
        );
        assert_eq!(*state.lock().unwrap(), previous);
        assert_eq!(proxy.bypass().unwrap(), "updated.example;<local>");

        proxy.enable("two", address).unwrap();
        let external = previous.managed("127.0.0.1:8888".parse().unwrap());
        *state.lock().unwrap() = external.clone();
        assert_eq!(
            proxy.restore(None).unwrap(),
            SystemProxyState::ChangedExternally
        );
        assert_eq!(*state.lock().unwrap(), external);
    }

    #[test]
    fn session_end_restores_proxy_and_prevents_queued_reactivation() {
        let directory = tempfile::tempdir().unwrap();
        let previous = Settings::WinInet {
            flags: 5,
            server: "old.example:8080".into(),
            pac_url: "http://old.example/proxy.pac".into(),
        };
        let state = Arc::new(Mutex::new(previous.clone()));
        let controller = || ProxyController {
            session_ending: false,
            journal: directory.path().join("proxy-recovery.json"),
            access: Box::new(Fake(state.clone(), Arc::default())),
        };
        let address = "127.0.0.1:34567".parse().unwrap();
        let mut proxy = controller();
        proxy.enable("one", address).unwrap();
        proxy.end_session().unwrap();
        proxy.end_session().unwrap();
        assert!(proxy.enable("two", address).is_err());
        assert_eq!(*state.lock().unwrap(), previous);
        assert!(!proxy.journal.exists());

        controller().enable("three", address).unwrap();
        assert_ne!(*state.lock().unwrap(), previous);
        assert_eq!(
            controller().restore(None).unwrap(),
            SystemProxyState::Inactive
        );
        assert_eq!(*state.lock().unwrap(), previous);
    }
}
