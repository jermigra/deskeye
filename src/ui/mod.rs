mod app;
pub mod dashboard;
pub mod diagnostics;
mod history;
pub(crate) mod theme;
mod widgets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Page {
    Dashboard,
    History,
    Diagnostics,
    Settings,
}

pub use app::terminal::{run, run_with_mouse};
