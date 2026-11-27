mod model;
mod storage;

pub use model::{ActivityConfig, AppConfig, CameraConfig, DetectionConfig, UserConfig};
pub use storage::{ConfigStore, default_config_path, load, save};
