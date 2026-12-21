mod app;
pub mod dashboard;
pub mod diagnostics;
mod history;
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
pub(crate) use app::embedded::run_embedded;
#[cfg(all(feature = "terminal-preview", target_os = "linux"))]
pub use app::preview;
pub use app::terminal::{run, run_with_mouse};
