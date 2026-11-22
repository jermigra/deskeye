//! Application configuration loading and validation.

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{
    monitor::{
        DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT, DEFAULT_MINIMUM_REFERENCE_AGREEMENT_PERCENT,
        DEFAULT_MINIMUM_REFERENCE_CONFIDENCE_PERCENT,
    },
    runtime::{MonitoringMode, RuntimeConfig},
};
use deskeye_engine::AnalysisConfig;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct FileConfig {
    camera: CameraFileConfig,
    runtime: RuntimeFileConfig,
    monitor: MonitorFileConfig,
    algorithm: AlgorithmFileConfig,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct CameraFileConfig {
    device_index: i32,
    capture_duration_ms: u64,
    sample_count: usize,
}

impl Default for CameraFileConfig {
    fn default() -> Self {
        let defaults = RuntimeConfig::default();
        Self {
            device_index: defaults.device_index,
            capture_duration_ms: defaults.capture_duration.as_millis() as u64,
            sample_count: defaults.sample_count,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct RuntimeFileConfig {
    sample_interval_secs: u64,
    activity_poll_interval_ms: u64,
    inactivity_timeout_secs: u64,
    monitoring_mode: MonitoringMode,
    tracking_fps: u32,
    settle_duration_secs: u64,
}

impl Default for RuntimeFileConfig {
    fn default() -> Self {
        let defaults = RuntimeConfig::default();
        Self {
            sample_interval_secs: defaults.sample_interval.as_secs(),
            activity_poll_interval_ms: defaults.activity_poll_interval.as_millis() as u64,
            inactivity_timeout_secs: defaults.inactivity_timeout.as_secs(),
            monitoring_mode: defaults.monitoring_mode,
            tracking_fps: defaults.tracking_fps,
            settle_duration_secs: defaults.settle_duration.as_secs(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct MonitorFileConfig {
    minimum_position_confidence_percent: f64,
    minimum_reference_confidence_percent: f64,
    minimum_reference_agreement_percent: f64,
}

impl Default for MonitorFileConfig {
    fn default() -> Self {
        Self {
            minimum_position_confidence_percent: DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT,
            minimum_reference_confidence_percent: DEFAULT_MINIMUM_REFERENCE_CONFIDENCE_PERCENT,
            minimum_reference_agreement_percent: DEFAULT_MINIMUM_REFERENCE_AGREEMENT_PERCENT,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
struct AlgorithmFileConfig {
    base_tile_columns: i32,
    base_tile_rows: i32,
    tile_stride_divisor: i32,
    profile_strips_per_tile: usize,
    max_profile_shift_fraction: f64,
    min_profile_overlap_fraction: f64,
    profile_overlap_score_exponent: f64,
    subpixel_offset_limit: f64,
    center_region_half_width_fraction: f64,
    side_region_weight: f64,
    center_region_weight: f64,
    top_tile_weight: f64,
    middle_tile_weight: f64,
    bottom_tile_weight: f64,
    max_horizontal_dx_fraction: f64,
    dx_weight_floor: f64,
    profile_full_weight_response: f64,
    min_nonzero_vertical_shift_px: f64,
    near_zero_dy_estimate_weight: f64,
    min_meaningful_vertical_shift_px: f64,
    max_magnitude_spread_confidence_penalty: f64,
}

impl Default for AlgorithmFileConfig {
    fn default() -> Self {
        AnalysisConfig::default().into()
    }
}

impl From<AnalysisConfig> for AlgorithmFileConfig {
    fn from(config: AnalysisConfig) -> Self {
        Self {
            base_tile_columns: config.base_tile_columns,
            base_tile_rows: config.base_tile_rows,
            tile_stride_divisor: config.tile_stride_divisor,
            profile_strips_per_tile: config.profile_strips_per_tile,
            max_profile_shift_fraction: config.max_profile_shift_fraction,
            min_profile_overlap_fraction: config.min_profile_overlap_fraction,
            profile_overlap_score_exponent: config.profile_overlap_score_exponent,
            subpixel_offset_limit: config.subpixel_offset_limit,
            center_region_half_width_fraction: config.center_region_half_width_fraction,
            side_region_weight: config.side_region_weight,
            center_region_weight: config.center_region_weight,
            top_tile_weight: config.top_tile_weight,
            middle_tile_weight: config.middle_tile_weight,
            bottom_tile_weight: config.bottom_tile_weight,
            max_horizontal_dx_fraction: config.max_horizontal_dx_fraction,
            dx_weight_floor: config.dx_weight_floor,
            profile_full_weight_response: config.profile_full_weight_response,
            min_nonzero_vertical_shift_px: config.min_nonzero_vertical_shift_px,
            near_zero_dy_estimate_weight: config.near_zero_dy_estimate_weight,
            min_meaningful_vertical_shift_px: config.min_meaningful_vertical_shift_px,
            max_magnitude_spread_confidence_penalty: config.max_magnitude_spread_confidence_penalty,
        }
    }
}

impl From<AlgorithmFileConfig> for AnalysisConfig {
    fn from(config: AlgorithmFileConfig) -> Self {
        Self {
            base_tile_columns: config.base_tile_columns,
            base_tile_rows: config.base_tile_rows,
            tile_stride_divisor: config.tile_stride_divisor,
            profile_strips_per_tile: config.profile_strips_per_tile,
            max_profile_shift_fraction: config.max_profile_shift_fraction,
            min_profile_overlap_fraction: config.min_profile_overlap_fraction,
            profile_overlap_score_exponent: config.profile_overlap_score_exponent,
            subpixel_offset_limit: config.subpixel_offset_limit,
            center_region_half_width_fraction: config.center_region_half_width_fraction,
            side_region_weight: config.side_region_weight,
            center_region_weight: config.center_region_weight,
            top_tile_weight: config.top_tile_weight,
            middle_tile_weight: config.middle_tile_weight,
            bottom_tile_weight: config.bottom_tile_weight,
            max_horizontal_dx_fraction: config.max_horizontal_dx_fraction,
            dx_weight_floor: config.dx_weight_floor,
            profile_full_weight_response: config.profile_full_weight_response,
            min_nonzero_vertical_shift_px: config.min_nonzero_vertical_shift_px,
            near_zero_dy_estimate_weight: config.near_zero_dy_estimate_weight,
            min_meaningful_vertical_shift_px: config.min_meaningful_vertical_shift_px,
            max_magnitude_spread_confidence_penalty: config.max_magnitude_spread_confidence_penalty,
        }
    }
}

/// Load settings from an explicit path, or from the standard per-user path.
/// A missing implicit file means defaults; an explicitly requested file must exist.
pub fn load(path: Option<&Path>) -> Result<RuntimeConfig, Box<dyn std::error::Error>> {
    let explicit = path.is_some();
    let path = path.map(Path::to_owned).or_else(default_config_path);
    load_from_path(path.as_deref(), explicit)
}

/// Load settings and return the path the configuration UI should write to.
pub fn load_with_path(
    explicit_path: Option<&Path>,
) -> Result<(RuntimeConfig, PathBuf), Box<dyn std::error::Error>> {
    let (path, explicit) = match explicit_path {
        Some(path) => (path.to_owned(), true),
        None => (
            default_config_path().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    "cannot determine the configuration directory; set XDG_CONFIG_HOME or HOME",
                )
            })?,
            false,
        ),
    };
    let config = load_from_path(Some(&path), explicit)?;
    Ok((config, path))
}

/// Persist validated settings with an atomic file replacement.
pub fn save(path: &Path, config: &RuntimeConfig) -> io::Result<()> {
    config.validate()?;
    let serialized = toml::to_string_pretty(&FileConfig::from(config))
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
        fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

impl From<&RuntimeConfig> for FileConfig {
    fn from(config: &RuntimeConfig) -> Self {
        Self {
            camera: CameraFileConfig {
                device_index: config.device_index,
                capture_duration_ms: config.capture_duration.as_millis() as u64,
                sample_count: config.sample_count,
            },
            runtime: RuntimeFileConfig {
                sample_interval_secs: config.sample_interval.as_secs(),
                activity_poll_interval_ms: config.activity_poll_interval.as_millis() as u64,
                inactivity_timeout_secs: config.inactivity_timeout.as_secs(),
                monitoring_mode: config.monitoring_mode,
                tracking_fps: config.tracking_fps,
                settle_duration_secs: config.settle_duration.as_secs(),
            },
            monitor: MonitorFileConfig {
                minimum_position_confidence_percent: config.minimum_position_confidence_percent,
                minimum_reference_confidence_percent: config.minimum_reference_confidence_percent,
                minimum_reference_agreement_percent: config.minimum_reference_agreement_percent,
            },
            algorithm: config.analysis.into(),
        }
    }
}

fn load_from_path(
    path: Option<&Path>,
    explicit: bool,
) -> Result<RuntimeConfig, Box<dyn std::error::Error>> {
    let file_config = match path {
        Some(path) if path.exists() => {
            let contents = fs::read_to_string(path)?;
            toml::from_str::<FileConfig>(&contents).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("invalid configuration in {}: {error}", path.display()),
                )
            })?
        }
        Some(path) if explicit => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("configuration file does not exist: {}", path.display()),
            )
            .into());
        }
        _ => FileConfig::default(),
    };

    let config = RuntimeConfig {
        device_index: file_config.camera.device_index,
        sample_interval: Duration::from_secs(file_config.runtime.sample_interval_secs),
        activity_poll_interval: Duration::from_millis(
            file_config.runtime.activity_poll_interval_ms,
        ),
        inactivity_timeout: Duration::from_secs(file_config.runtime.inactivity_timeout_secs),
        monitoring_mode: file_config.runtime.monitoring_mode,
        tracking_fps: file_config.runtime.tracking_fps,
        settle_duration: Duration::from_secs(file_config.runtime.settle_duration_secs),
        capture_duration: Duration::from_millis(file_config.camera.capture_duration_ms),
        sample_count: file_config.camera.sample_count,
        minimum_position_confidence_percent: file_config
            .monitor
            .minimum_position_confidence_percent,
        minimum_reference_confidence_percent: file_config
            .monitor
            .minimum_reference_confidence_percent,
        minimum_reference_agreement_percent: file_config
            .monitor
            .minimum_reference_agreement_percent,
        analysis: file_config.algorithm.into(),
    };
    config.validate()?;
    Ok(config)
}

fn default_config_path() -> Option<PathBuf> {
    if let Some(config_home) = env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(config_home).join("deskeye/config.toml"));
    }
    env::var_os("HOME").map(|home| PathBuf::from(home).join(".config/deskeye/config.toml"))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::{fs, time::Duration};

    use super::{load, load_from_path};
    use crate::runtime::MonitoringMode;
    use crate::runtime::RuntimeConfig;
    use deskeye_engine::AnalysisConfig;

    fn temp_config_path() -> std::path::PathBuf {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "deskeye-config-{}-{}.toml",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn missing_implicit_file_uses_defaults() {
        let config = load_from_path(
            Some(std::path::Path::new("/definitely/missing/deskeye.toml")),
            true,
        )
        .unwrap_err();
        assert!(
            config
                .to_string()
                .contains("configuration file does not exist")
        );
        let config = load_from_path(None, false).unwrap();
        assert_eq!(config.sample_interval, Duration::from_secs(120));
        assert_eq!(config.device_index, 0);
    }

    #[test]
    fn partial_file_uses_defaults_for_unspecified_values() {
        let path = temp_config_path();
        fs::write(
            &path,
            "[runtime]\nsample_interval_secs = 90\n[algorithm]\nbase_tile_columns = 5\n",
        )
        .unwrap();
        let config = load(Some(&path)).unwrap();
        let _ = fs::remove_file(path);

        assert_eq!(config.sample_interval, Duration::from_secs(90));
        assert_eq!(config.device_index, 0);
        assert_eq!(config.sample_count, 10);
        assert_eq!(config.analysis.base_tile_columns, 5);
        assert_eq!(config.monitoring_mode, MonitoringMode::Periodic);
    }

    #[test]
    fn rejects_invalid_settings_and_unknown_keys() {
        for contents in [
            "[runtime]\nsample_interval_secs = 0\n",
            "[camera]\nsample_count = 0\n",
            "[monitor]\nminimum_position_confidence_percent = 101.0\n",
            "[monitor]\nminimum_reference_confidence_percent = -1.0\n",
            "[monitor]\nminimum_reference_agreement_percent = 101.0\n",
            "[algorithm]\nbase_tile_rows = 0\n",
            "[algorithm]\nprofile_full_weight_response = nan\n",
            "[runtime]\nunknown = true\n",
            "[runtime]\ntracking_fps = 0\n",
            "[runtime]\nsettle_duration_secs = 0\n",
        ] {
            let path = temp_config_path();
            fs::write(&path, contents).unwrap();
            assert!(load(Some(&path)).is_err(), "accepted {contents}");
            let _ = fs::remove_file(path);
        }
    }

    #[test]
    fn save_round_trips_and_creates_parent_directories() {
        let path = temp_config_path().join("settings/config.toml");
        let config = RuntimeConfig {
            device_index: 3,
            sample_count: 14,
            minimum_reference_confidence_percent: 75.0,
            minimum_reference_agreement_percent: 95.0,
            monitoring_mode: MonitoringMode::Hybrid,
            tracking_fps: 3,
            settle_duration: Duration::from_secs(4),
            analysis: AnalysisConfig {
                base_tile_rows: 3,
                ..AnalysisConfig::default()
            },
            ..RuntimeConfig::default()
        };

        super::save(&path, &config).unwrap();
        let loaded = load(Some(&path)).unwrap();
        let _ = fs::remove_dir_all(path.parent().unwrap().parent().unwrap());

        assert_eq!(loaded.device_index, 3);
        assert_eq!(loaded.sample_count, 14);
        assert_eq!(loaded.minimum_reference_confidence_percent, 75.0);
        assert_eq!(loaded.minimum_reference_agreement_percent, 95.0);
        assert_eq!(loaded.analysis.base_tile_rows, 3);
        assert_eq!(loaded.monitoring_mode, MonitoringMode::Hybrid);
        assert_eq!(loaded.tracking_fps, 3);
        assert_eq!(loaded.settle_duration, Duration::from_secs(4));
        assert_eq!(loaded.sample_interval, config.sample_interval);
    }
}
