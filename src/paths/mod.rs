//! Compatibility facade for application paths provided by the OSAL.

pub fn default_config_path() -> std::io::Result<std::path::PathBuf> {
    crate::osal::default_config_path()
}

pub fn default_history_path() -> std::io::Result<std::path::PathBuf> {
    crate::osal::default_history_path()
}
