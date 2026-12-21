use std::{io, path::Path};

use crate::{
    config::{self, ConfigStore},
    monitor::MonitorService,
    ui,
};

pub fn run(explicit_path: Option<&Path>, force_tui: bool) -> io::Result<()> {
    run_options(explicit_path, force_tui, false)
}

pub fn run_options(explicit_path: Option<&Path>, force_tui: bool, mouse: bool) -> io::Result<()> {
    // OpenCV writes native backend diagnostics directly to stderr. Camera errors
    // are already surfaced through runtime state, so keep them out of the TUI.
    opencv::core::set_log_level(opencv::core::LogLevel::LOG_LEVEL_SILENT).map_err(|error| {
        io::Error::other(format!("could not configure OpenCV logging: {error}"))
    })?;
    let path = match explicit_path {
        Some(path) => path.to_path_buf(),
        None => config::default_config_path()?,
    };

    #[cfg(all(target_os = "linux", feature = "linux-desktop"))]
    if !force_tui {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "the DeskEye desktop app needs an X11 or Wayland session; use --tui in a terminal",
            ));
        }
        let store = ConfigStore::new(path);
        return crate::desktop::run(store);
    }

    #[cfg(not(all(target_os = "linux", feature = "linux-desktop")))]
    let _ = force_tui;

    let config = config::load(&path)?;
    let store = ConfigStore::new(path);
    let runtime = MonitorService::start(config.clone(), store)?;
    ui::run_with_mouse(runtime, config, mouse)
}

#[cfg(all(target_os = "linux", feature = "linux-desktop"))]
pub fn run_desktop_client() -> io::Result<()> {
    use std::{
        fs::File,
        os::{
            fd::FromRawFd,
            unix::{fs::FileTypeExt, net::UnixStream},
        },
    };
    let fd = crate::desktop::protocol::CONTROL_FD;
    if !std::fs::metadata(format!("/proc/self/fd/{fd}"))?
        .file_type()
        .is_socket()
    {
        return Err(io::Error::other(
            "DeskEye's internal UI requires an inherited control socket",
        ));
    }
    // Both descriptors are mapped by our VTE launcher before exec. Validate
    // them before taking ownership; no worker threads exist in the helper yet.
    std::fs::metadata("/proc/self/fd/4")?;
    let log = unsafe { File::from_raw_fd(4) };
    // SAFETY: descriptor 4 is live and owned above. Keep stderr outside the PTY
    // so a native/library diagnostic cannot overwrite the Ratatui display.
    if unsafe { libc::dup2(4, libc::STDERR_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    drop(log);
    // SAFETY: fd is the validated socket, exclusively owned by this helper.
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    ui::run_embedded(stream)
}
