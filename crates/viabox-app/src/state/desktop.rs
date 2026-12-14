use super::*;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DesktopPreferences {
    pub silent: bool,
    pub auto_launch: bool,
    pub theme: usize,
    pub language: crate::i18n::Language,
    #[serde(default = "default_days")]
    pub history_days: u32,
}

fn default_days() -> u32 {
    30
}

impl Default for DesktopPreferences {
    fn default() -> Self {
        Self {
            silent: false,
            auto_launch: false,
            theme: 0,
            language: Default::default(),
            history_days: 30,
        }
    }
}
