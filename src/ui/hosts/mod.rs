//! Runtime hosts for the shared terminal UI.
//!
//! Standalone and desktop-child modes use the same controller and renderers;
//! they differ only in where commands and runtime events come from.

#[cfg(all(target_os = "linux", feature = "linux-desktop"))]
pub(super) mod desktop_child;
#[cfg(all(target_os = "linux", feature = "linux-desktop"))]
pub mod preview;
mod session;
pub(super) mod standalone;
