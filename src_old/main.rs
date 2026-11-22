use std::{
    error::Error,
    path::{Path, PathBuf},
};

use clap::{Parser, Subcommand, ValueEnum};
use deskeye::cli;
use deskeye_engine::{Analysis, ImagesLoaded, VerticalPixelDirection};

mod report;

#[derive(Debug, Parser)]
#[command(name = "deskeye", about = "Analyze desk-camera frame movement")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ReferencePosition {
    Sitting,
    Standing,
}

impl ReferencePosition {
    fn expected_vertical_direction(self) -> VerticalPixelDirection {
        match self {
            Self::Sitting => VerticalPixelDirection::Down,
            Self::Standing => VerticalPixelDirection::Up,
        }
    }
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Compare vertical motion across corresponding tiles in two frames.
    Compare {
        /// Reference image (for example, the sitting-desk frame).
        #[arg(long, value_name = "IMAGE")]
        reference: PathBuf,

        /// Comparison image (for example, the standing-desk frame).
        #[arg(long, value_name = "IMAGE")]
        comparison: PathBuf,

        /// Known reference position; opposite-direction tile estimates vote as zero.
        #[arg(long, value_enum, value_name = "POSITION")]
        reference_position: ReferencePosition,

        /// Write a self-contained HTML report with tile votes and profile diagnostics.
        #[arg(long, value_name = "HTML")]
        html_report: Option<PathBuf>,
    },
    /// Calibrate the current desk position and capture reference frames.
    Live {
        /// Read settings from this TOML file instead of the default location.
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
    },
}

fn main() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        Command::Compare {
            reference,
            comparison,
            reference_position,
            html_report,
        } => {
            init_tracing();
            compare_frames(
                &reference,
                &comparison,
                reference_position.expected_vertical_direction(),
                html_report.as_deref(),
            )
        }
        Command::Live { config } => {
            let (config, config_path) = deskeye::config::load_with_path(config.as_deref())?;
            cli::run_interactive(config, config_path)
        }
    }
}

fn init_tracing() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
}

fn compare_frames(
    reference_path: &Path,
    comparison_path: &Path,
    expected_direction: VerticalPixelDirection,
    html_report: Option<&Path>,
) -> Result<(), Box<dyn Error>> {
    let result = Analysis::<ImagesLoaded>::new(reference_path, comparison_path)?
        .analyze(expected_direction)?;
    let estimate = result.estimate();

    tracing::info!(
        expected_direction = ?expected_direction,
        dy = ?estimate.dy,
        has_vertical_shift = ?estimate.has_vertical_shift(),
        confidence = estimate.confidence,
        "Frame translation analysis"
    );
    if let Some(path) = html_report {
        report::write_html_report(&result, reference_path, comparison_path, path)?;
        tracing::info!(report = %path.display(), "Wrote HTML tile diagnostics");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::Parser;
    use deskeye_engine::VerticalPixelDirection;
    use std::path::PathBuf;

    #[test]
    fn compare_requires_reference_position() {
        let result = Cli::try_parse_from([
            "deskeye",
            "compare",
            "--reference",
            "reference.jpg",
            "--comparison",
            "comparison.jpg",
        ]);

        assert!(result.is_err());
    }

    #[test]
    fn compare_maps_reference_positions_to_expected_directions() {
        for (position, expected) in [
            ("sitting", VerticalPixelDirection::Down),
            ("standing", VerticalPixelDirection::Up),
        ] {
            let cli = Cli::try_parse_from([
                "deskeye",
                "compare",
                "--reference",
                "reference.jpg",
                "--comparison",
                "comparison.jpg",
                "--reference-position",
                position,
            ])
            .unwrap();
            let Command::Compare {
                reference_position, ..
            } = cli.command
            else {
                panic!("expected compare command");
            };
            assert_eq!(reference_position.expected_vertical_direction(), expected);
        }
    }

    #[test]
    fn compare_accepts_optional_html_report() {
        let cli = Cli::try_parse_from([
            "deskeye",
            "compare",
            "--reference",
            "tests/fixtures/public/sitting_bg_only.jpg",
            "--comparison",
            "tests/fixtures/public/standing_bg_only.jpg",
            "--reference-position",
            "sitting",
            "--html-report",
            "target/pair-report.html",
        ])
        .unwrap();
        let Command::Compare { html_report, .. } = cli.command else {
            panic!("expected compare command");
        };
        assert_eq!(html_report, Some(PathBuf::from("target/pair-report.html")));
    }

    #[test]
    fn live_accepts_an_optional_configuration_file_but_no_device_argument() {
        assert!(Cli::try_parse_from(["deskeye", "live"]).is_ok());
        assert!(Cli::try_parse_from(["deskeye", "live", "--config", "settings.toml"]).is_ok());
        assert!(Cli::try_parse_from(["deskeye", "live", "--device", "2"]).is_err());
    }
}
