//! Default application locations. Storage formats and I/O belong to their consumers.

mod linux;

pub use linux::{default_config_path, default_history_path};
