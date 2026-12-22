//! Runs the production UI controller against an in-memory sample backend.

#[cfg(target_os = "linux")]
#[path = "terminal-preview/capture.rs"]
mod capture;
#[cfg(target_os = "linux")]
#[path = "terminal-preview/window.rs"]
mod window;

#[cfg(target_os = "linux")]
use clap::Parser;

#[cfg(target_os = "linux")]
const CONTROL_FD: i32 = 3;

#[cfg(target_os = "linux")]
#[derive(Clone, Debug, Parser)]
#[command(about = "Preview DeskEye's live interface with sample data only")]
pub(crate) struct Options {
    /// Start the sample desk in the standing position.
    #[arg(long)]
    standing: bool,

    /// Exercise the rendered interface and save screenshots, then exit.
    #[arg(long, value_name = "DIRECTORY")]
    capture_dir: Option<std::path::PathBuf>,

    #[arg(long, hide = true)]
    child: bool,

    #[arg(long, hide = true, requires = "child")]
    control_fd: Option<i32>,
}

#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::os::{
        fd::FromRawFd,
        unix::{fs::FileTypeExt, net::UnixStream},
    };

    let options = Options::parse();
    if !options.child {
        return window::run(options);
    }
    if options.control_fd != Some(CONTROL_FD)
        || !std::fs::metadata(format!("/proc/self/fd/{CONTROL_FD}"))?
            .file_type()
            .is_socket()
    {
        return Err("The preview helper requires an inherited control socket".into());
    }
    // SAFETY: VTE maps the parent's owned socket to fd 3 before exec. The
    // validated descriptor is owned exclusively by this single-threaded helper.
    let control = unsafe { UnixStream::from_raw_fd(CONTROL_FD) };
    deskeye::ui::preview::run_terminal(control, options.standing)?;
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("The embedded terminal preview is Linux-only; the standalone TUI is unchanged.");
    std::process::exit(1);
}
