use std::{error::Error, path::PathBuf};

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "deskeye", about = "Monitor sit/stand desk movement", version)]
struct Cli {
    /// Read and write settings at this TOML path instead of the user default.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,

    /// Run the terminal interface instead of the Linux desktop application.
    #[arg(long)]
    tui: bool,

    /// Enable mouse controls in the standalone terminal interface.
    #[arg(long, requires = "tui")]
    mouse: bool,

    #[cfg(all(target_os = "linux", feature = "linux-desktop"))]
    #[arg(long, hide = true, conflicts_with_all = ["config", "tui", "mouse"])]
    desktop_client: bool,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Cli::parse();
    #[cfg(all(target_os = "linux", feature = "linux-desktop"))]
    if args.desktop_client {
        deskeye::cli::run_desktop_client()?;
        return Ok(());
    }
    deskeye::cli::run_options(args.config.as_deref(), args.tui, args.mouse)?;
    Ok(())
}
