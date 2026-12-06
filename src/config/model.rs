use serde::{Deserialize, Serialize};

pub const CONFIG_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppConfig {
    pub version: u32,
    pub camera: CameraConfig,
    pub detection: DetectionConfig,
    pub activity: ActivityConfig,
    pub user: UserConfig,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            camera: CameraConfig::default(),
            detection: DetectionConfig::default(),
            activity: ActivityConfig::default(),
            user: UserConfig::default(),
        }
    }
}

impl AppConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.version != CONFIG_VERSION {
            return Err(format!(
                "unsupported configuration version {}; expected {CONFIG_VERSION}",
                self.version
            ));
        }
        if self.camera.device_index.is_some_and(|device| device < 0) {
            return Err("camera device index must be zero or greater".into());
        }
        if !(1..=10).contains(&self.camera.processing_fps) {
            return Err("processing FPS must be between 1 and 10".into());
        }
        validate_duration(
            "minimum motion duration",
            self.detection.minimum_motion_duration,
            1,
            60,
        )?;
        validate_duration(
            "stability duration",
            self.detection.stability_duration,
            1,
            30,
        )?;
        validate_duration("activity poll interval", self.activity.poll_interval, 1, 60)?;
        validate_duration(
            "inactivity timeout",
            self.activity.inactivity_timeout,
            1,
            86_400,
        )?;
        validate_optional_minutes(
            "sitting reminder threshold",
            self.user.sitting_reminder_minutes,
        )?;
        validate_optional_minutes("daily standing goal", self.user.daily_standing_goal_minutes)?;
        if !(1..=1_440).contains(&self.user.sitting_reminder_snooze_minutes) {
            return Err(
                "sitting reminder snooze duration must be between 1 and 1440 minutes".into(),
            );
        }
        Ok(())
    }
}

fn validate_duration(label: &str, value: u64, minimum: u64, maximum: u64) -> Result<(), String> {
    if value < minimum || value > maximum {
        return Err(format!(
            "{label} must be between {} and {} seconds",
            minimum, maximum
        ));
    }
    Ok(())
}

fn validate_optional_minutes(label: &str, value: u64) -> Result<(), String> {
    if value > 1_440 {
        return Err(format!("{label} must be Off or between 1 and 1440 minutes"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CameraConfig {
    pub device_index: Option<i32>,
    pub processing_fps: u32,
}

impl Default for CameraConfig {
    fn default() -> Self {
        Self {
            device_index: None,
            processing_fps: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DetectionConfig {
    pub minimum_motion_duration: u64,
    pub stability_duration: u64,
}

impl Default for DetectionConfig {
    fn default() -> Self {
        Self {
            minimum_motion_duration: 4,
            stability_duration: 3,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ActivityConfig {
    pub poll_interval: u64,
    pub inactivity_timeout: u64,
}

impl Default for ActivityConfig {
    fn default() -> Self {
        Self {
            poll_interval: 1,
            inactivity_timeout: 300,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UserConfig {
    /// Zero disables the sitting reminder preference.
    pub sitting_reminder_minutes: u64,
    /// Duration in minutes before a snoozed sitting reminder is shown again.
    pub sitting_reminder_snooze_minutes: u64,
    /// Zero disables the daily standing goal preference.
    pub daily_standing_goal_minutes: u64,
}

impl Default for UserConfig {
    fn default() -> Self {
        Self {
            sitting_reminder_minutes: 45,
            sitting_reminder_snooze_minutes: 10,
            daily_standing_goal_minutes: 60,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_product_decisions() {
        let config = AppConfig::default();
        assert_eq!(config.camera.processing_fps, 2);
        assert_eq!(config.detection.minimum_motion_duration, 4);
        assert_eq!(config.detection.stability_duration, 3);
        assert_eq!(config.activity.inactivity_timeout, 300);
        assert_eq!(config.user.sitting_reminder_minutes, 45);
        assert_eq!(config.user.sitting_reminder_snooze_minutes, 10);
        assert_eq!(config.user.daily_standing_goal_minutes, 60);
        assert!(config.validate().is_ok());
    }

    #[test]
    fn rejects_invalid_and_unknown_settings() {
        let mut config = AppConfig::default();
        config.camera.processing_fps = 0;
        assert!(config.validate().is_err());
        assert!(toml::from_str::<AppConfig>("version = 1\nunknown = true").is_err());
        assert!(
            toml::from_str::<AppConfig>("[advanced]\ninvert_motion_direction = false").is_err()
        );
    }

    #[test]
    fn rejects_old_configuration_shape() {
        assert!(
            toml::from_str::<AppConfig>("[camera]\ndevice_index = 0\ncapture_duration_ms = 2000")
                .is_err()
        );
    }

    #[test]
    fn partial_new_config_uses_defaults() {
        let config: AppConfig = toml::from_str("[camera]\nprocessing_fps = 3").unwrap();
        assert_eq!(config.camera.processing_fps, 3);
        assert_eq!(config.detection.minimum_motion_duration, 4);
        assert_eq!(config.activity.inactivity_timeout, 300);
        assert_eq!(config.user.sitting_reminder_minutes, 45);
        assert_eq!(config.user.sitting_reminder_snooze_minutes, 10);
        assert_eq!(config.user.daily_standing_goal_minutes, 60);
    }

    #[test]
    fn user_preferences_allow_off_and_up_to_one_day() {
        let mut config = AppConfig::default();
        config.user.sitting_reminder_minutes = 0;
        config.user.daily_standing_goal_minutes = 1_440;
        assert!(config.validate().is_ok());

        config.user.daily_standing_goal_minutes = 1_441;
        assert!(config.validate().is_err());

        config.user.daily_standing_goal_minutes = 60;
        config.user.sitting_reminder_snooze_minutes = 0;
        assert!(config.validate().is_err());
    }
}
