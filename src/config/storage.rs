use std::{
    env, fs, io,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

use super::AppConfig;

#[derive(Clone, Debug)]
pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> io::Result<AppConfig> {
        load(&self.path)
    }

    pub fn save(&self, config: &AppConfig) -> io::Result<()> {
        save(&self.path, config)
    }
}

pub fn default_config_path() -> io::Result<PathBuf> {
    if let Some(config_home) = env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(config_home).join("deskeye/config.toml"));
    }
    env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".config/deskeye/config.toml"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "set XDG_CONFIG_HOME or HOME"))
}

pub fn load(path: &Path) -> io::Result<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let text = fs::read_to_string(path)?;
    let config: AppConfig = toml::from_str(&text).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid configuration in {}: {error}", path.display()),
        )
    })?;
    config.validate().map_err(|message| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid configuration in {}: {message}", path.display()),
        )
    })?;
    Ok(config)
}

pub fn save(path: &Path, config: &AppConfig) -> io::Result<()> {
    config
        .validate()
        .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
    let serialized = toml::to_string_pretty(config)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;

    static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);
    let temp_path = parent.join(format!(
        ".deskeye-config-{}-{}.tmp",
        std::process::id(),
        NEXT_TEMP_ID.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(serialized.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp_path, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp_path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path() -> PathBuf {
        env::temp_dir().join(format!(
            "deskeye-config-test-{}-{}.toml",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn missing_file_uses_defaults_and_save_round_trips() {
        let path = temp_path();
        assert_eq!(load(&path).unwrap(), AppConfig::default());
        let mut config = AppConfig::default();
        config.camera.device_index = Some(2);
        config.user.sitting_reminder_minutes = 0;
        config.user.sitting_reminder_snooze_minutes = 25;
        config.user.daily_standing_goal_minutes = 95;
        save(&path, &config).unwrap();
        assert_eq!(load(&path).unwrap(), config);
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn invalid_file_is_not_replaced_by_defaults() {
        let path = temp_path();
        fs::write(
            &path,
            "[camera]\ndevice_index = 0\ncapture_duration_ms = 2000",
        )
        .unwrap();
        assert_eq!(load(&path).unwrap_err().kind(), io::ErrorKind::InvalidData);
        fs::remove_file(path).unwrap();
    }
}
