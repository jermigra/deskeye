use std::{io, path::PathBuf};

pub(crate) mod linux;

pub trait PathProvider: Send + Sync {
    fn config_path(&self) -> io::Result<PathBuf>;
    fn history_path(&self) -> io::Result<PathBuf>;
}
