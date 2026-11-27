use std::{io, path::Path};

use crate::{
    config::{self, ConfigStore},
    runtime::MonitorRuntime,
    ui::run as run_ui,
};

pub fn run(explicit_path: Option<&Path>) -> io::Result<()> {
    // OpenCV writes native backend diagnostics directly to stderr. Camera errors
    // are already surfaced through runtime state, so keep them out of the TUI.
    opencv::core::set_log_level(opencv::core::LogLevel::LOG_LEVEL_SILENT).map_err(|error| {
        io::Error::other(format!("could not configure OpenCV logging: {error}"))
    })?;
    let path = match explicit_path {
        Some(path) => path.to_path_buf(),
        None => config::default_config_path()?,
    };
    let config = config::load(&path)?;
    let runtime = MonitorRuntime::start(config.clone(), ConfigStore::new(path))?;
    run_ui(runtime, config)
}
