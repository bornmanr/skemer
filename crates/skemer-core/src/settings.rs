use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;

use crate::paths;

/// User-facing Skemer settings. `check_interval_hours = 0` means "never".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub check_interval_hours: u32,
    pub notifications: bool,
    pub autostart: bool,
    pub close_to_tray: bool,
    pub include_flatpak_system: bool,
    pub include_flatpak_user: bool,
    pub include_npm: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            check_interval_hours: 6,
            notifications: true,
            autostart: true,
            close_to_tray: true,
            include_flatpak_system: true,
            include_flatpak_user: true,
            include_npm: true,
        }
    }
}

/// Check intervals offered by the UI. Anything else in the settings file is
/// rejected rather than handed to the timer.
pub const ALLOWED_CHECK_INTERVALS: [u32; 6] = [0, 1, 3, 6, 12, 24];

impl Settings {
    pub fn validate(&self) -> Result<()> {
        if !ALLOWED_CHECK_INTERVALS.contains(&self.check_interval_hours) {
            anyhow::bail!("check_interval_hours must be one of 0, 1, 3, 6, 12, or 24");
        }
        Ok(())
    }

    pub fn load() -> Result<Self> {
        let Some(path) = paths::config_file() else {
            return Ok(Self::default());
        };

        match fs::read_to_string(&path) {
            Ok(text) => {
                let settings: Self = serde_json::from_str(&text)
                    .with_context(|| format!("parse settings file {}", path.display()))?;
                settings.validate()?;
                Ok(settings)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => {
                Err(error).with_context(|| format!("read settings file {}", path.display()))
            }
        }
    }

    pub fn save(&self) -> Result<()> {
        self.validate()?;
        let Some(path) = paths::config_file() else {
            anyhow::bail!("no XDG config directory is available");
        };
        let parent = path
            .parent()
            .context("settings file has no parent directory")?;
        fs::create_dir_all(parent)
            .with_context(|| format!("create settings directory {}", parent.display()))?;
        let text = serde_json::to_string_pretty(self)?;
        let temporary = parent.join(format!(".settings.json.skemer-{}", std::process::id()));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .with_context(|| format!("create {}", temporary.display()))?;
        file.write_all(text.as_bytes())
            .with_context(|| format!("write {}", temporary.display()))?;
        file.sync_all().ok();
        fs::rename(&temporary, &path)
            .with_context(|| format!("replace setting file {}", path.display()))?;
        Ok(())
    }

    pub fn check_interval_minutes(&self) -> Option<u64> {
        if self.check_interval_hours == 0
            || !ALLOWED_CHECK_INTERVALS.contains(&self.check_interval_hours)
        {
            None
        } else {
            Some(u64::from(self.check_interval_hours) * 60)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_agreed_ux() {
        let settings = Settings::default();
        assert_eq!(settings.check_interval_hours, 6);
        assert!(settings.notifications);
        assert!(settings.autostart);
        assert!(settings.close_to_tray);
        assert!(settings.include_flatpak_system);
        assert!(settings.include_flatpak_user);
        assert!(settings.include_npm);
    }

    #[test]
    fn zero_interval_means_never() {
        let settings = Settings {
            check_interval_hours: 0,
            ..Settings::default()
        };
        assert_eq!(settings.check_interval_minutes(), None);
    }

    #[test]
    fn rejects_unknown_intervals() {
        let settings = Settings {
            check_interval_hours: 7,
            ..Settings::default()
        };
        assert!(settings.validate().is_err());
        assert_eq!(settings.check_interval_minutes(), None);
    }

    #[test]
    fn interval_is_converted_to_minutes() {
        let settings = Settings {
            check_interval_hours: 3,
            ..Settings::default()
        };
        assert_eq!(settings.check_interval_minutes(), Some(180));
    }
}
