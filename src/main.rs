use std::{error::Error, path::PathBuf};

use clap::Parser;

#[derive(Debug, Parser)]
#[command(name = "deskeye", about = "Monitor sit/stand desk movement", version)]
struct Cli {
    /// Read and write settings at this TOML path instead of the user default.
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = Cli::parse();
    deskeye::cli::run(args.config.as_deref())?;
    Ok(())
}
