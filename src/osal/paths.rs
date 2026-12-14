use std::{io, path::PathBuf};

#[cfg(target_os = "windows")]
pub(crate) mod windows;
pub(crate) mod xdg;

pub trait PathProvider: Send + Sync {
    fn config_path(&self) -> io::Result<PathBuf>;
    fn history_path(&self) -> io::Result<PathBuf>;
}
