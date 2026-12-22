mod app;
pub mod dashboard;
pub mod diagnostics;
mod history;
mod hosts;
pub(crate) mod theme;
mod widgets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    all(target_os = "linux", feature = "linux-desktop"),
    derive(serde::Serialize, serde::Deserialize)
)]
pub(crate) enum Page {
    Dashboard,
    History,
    Diagnostics,
    Settings,
}

#[cfg(all(target_os = "linux", feature = "linux-desktop"))]
pub(crate) use hosts::desktop_child::run_embedded;
#[cfg(all(feature = "linux-desktop", target_os = "linux"))]
pub use hosts::preview;
pub use hosts::standalone::{run, run_with_mouse};
