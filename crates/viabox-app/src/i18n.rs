use std::{borrow::Cow, path::Path};

use serde::{Deserialize, Serialize};
use viabox_core::BuiltinNames;

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub(crate) enum Language {
    #[default]
    #[serde(rename = "system")]
    System,
    #[serde(rename = "zh-CN")]
    Chinese,
    #[serde(rename = "en")]
    English,
}

impl Language {
    pub fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Chinese => "zh-CN",
            Self::English => "en",
        }
    }

    pub fn from_key(key: &str) -> Self {
        match key.trim() {
            "zh-CN" => Self::Chinese,
            "en" => Self::English,
            _ => Self::System,
        }
    }

    pub fn installed(executable: &Path) -> Self {
        std::fs::read_to_string(executable.with_file_name("install-language"))
            .map(|value| Self::from_key(&value))
            .unwrap_or_default()
    }

    fn resolve(self, system: &str) -> &'static str {
        match self {
            Self::System
                if system
                    .split(['-', '_'])
                    .next()
                    .is_some_and(|lang| lang.eq_ignore_ascii_case("zh")) =>
            {
                "zh-CN"
            }
            Self::System => "en",
            manual => manual.key(),
        }
    }

    pub fn apply(self) {
        let system = sys_locale::get_locale().unwrap_or_default();
        gpui_kit::component::set_locale(self.resolve(&system));
    }
}

pub fn tr(key: &'static str) -> &'static str {
    translated(key, &rust_i18n::locale())
}

fn translated(key: &'static str, locale: &str) -> &'static str {
    match rust_i18n::t!(key, locale = locale) {
        Cow::Borrowed(text) => text,
        Cow::Owned(_) => key,
    }
}

pub fn builtin_names() -> BuiltinNames {
    names_for(&rust_i18n::locale())
}

fn names_for(locale: &str) -> BuiltinNames {
    let label = |key| translated(key, locale);
    BuiltinNames {
        hong_kong: label("builtin.hong_kong"),
        taiwan: label("builtin.taiwan"),
        singapore: label("builtin.singapore"),
        japan: label("builtin.japan"),
        us: label("builtin.us"),
        korea: label("builtin.korea"),
        global: label("builtin.global"),
        reject_quic: label("builtin.reject_quic"),
        public_ip: label("builtin.public_ip"),
        google: label("builtin.google"),
        private_ip: label("builtin.private_ip"),
        private_domain: label("builtin.private_domain"),
        dns_ip: label("builtin.dns_ip"),
        dns_domain: label("builtin.dns_domain"),
        cn_ip: label("builtin.cn_ip"),
        cn_domain: label("builtin.cn_domain"),
        google_dns: label("builtin.google_dns"),
        cn_dns: label("builtin.cn_dns"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use regex::Regex;
    use std::collections::BTreeMap;
    use viabox_core::Profile;

    #[test]
    fn language_resolution_and_installer_marker() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("viabox.exe");
        assert_eq!(Language::installed(&exe), Language::System);
        for system in ["zh", "zh_CN", "zh-Hant-TW", "ZH-hk"] {
            assert_eq!(Language::System.resolve(system), "zh-CN");
        }
        for system in ["", "de-DE", "en-US", "zho"] {
            assert_eq!(Language::System.resolve(system), "en");
        }
        for language in [Language::Chinese, Language::English] {
            std::fs::write(
                dir.path().join("install-language"),
                format!("{}\r\n", language.key()),
            )
            .unwrap();
            assert_eq!(Language::installed(&exe), language);
            assert_eq!(language.resolve("zh-CN"), language.key());
            assert_eq!(language.resolve("en-US"), language.key());
        }
    }

    #[test]
    fn catalogs_have_identical_keys_and_parameters() {
        let parameter = Regex::new(r"%\{\w+\}").unwrap();
        let catalog = |source: &str, locale: &str| {
            let groups: BTreeMap<String, BTreeMap<String, String>> =
                serde_yaml::from_str(source).unwrap();
            let mut output = BTreeMap::new();
            for (group, entries) in groups {
                for (name, value) in entries {
                    let key = format!("{group}.{name}");
                    assert!(!value.is_empty(), "{key}");
                    assert_eq!(
                        rust_i18n::t!(&key, locale = locale),
                        value,
                        "{locale} {key}"
                    );
                    let mut parameters = parameter
                        .find_iter(&value)
                        .map(|m| m.as_str().to_owned())
                        .collect::<Vec<_>>();
                    parameters.sort();
                    output.insert(key, parameters);
                }
            }
            output
        };
        let english = catalog(include_str!("../locales/en.yml"), "en");
        let chinese = catalog(include_str!("../locales/zh-CN.yml"), "zh-CN");
        assert_eq!(english, chinese);
    }

    #[test]
    fn profile_names_belong_to_the_initial_language_only() {
        let mut profile = Profile::with_defaults(&names_for("zh-CN")).unwrap();
        assert!(profile.groups.iter().any(|group| group.name == "香港"));
        assert!(
            profile
                .rules
                .iter()
                .any(|rule| rule.name == "Google 走代理")
        );
        profile.groups[0].name = "My group".into();
        let persisted = serde_json::to_vec(&profile).unwrap();
        let english = Profile::with_defaults(&names_for("en")).unwrap();
        assert!(english.groups.iter().any(|group| group.name == "Hong Kong"));
        assert!(english.rules.iter().any(|rule| rule.name == "Proxy Google"));
        let loaded: Profile = serde_json::from_slice(&persisted).unwrap();
        assert_eq!(loaded.groups[0].name, "My group");
        assert!(loaded.rules.iter().any(|rule| rule.name == "Google 走代理"));
    }
}
