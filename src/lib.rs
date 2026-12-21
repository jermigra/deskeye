//! DeskEye application logic.

pub mod camera;
pub mod cli;
pub mod config;
pub mod detection;
pub mod domain;
pub mod history;
pub mod monitor;
pub mod notifications;
pub mod osal;
pub mod ui;

#[cfg(all(target_os = "linux", feature = "linux-desktop"))]
pub(crate) mod desktop;
