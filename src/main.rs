use std::{error::Error, path::PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use deskeye::translation;

mod camera;
mod session;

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
    fn expected_vertical_direction(self) -> translation::ExpectedVerticalDirection {
        match self {
            Self::Sitting => translation::ExpectedVerticalDirection::Down,
            Self::Standing => translation::ExpectedVerticalDirection::Up,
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
    },
    /// Calibrate the current desk position and capture reference frames.
    Live {
        /// Camera device index (usually 0 for the default camera).
        #[arg(long, default_value_t = 0, value_name = "INDEX")]
        device: i32,
    },
}

fn main() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        Command::Compare {
            reference,
            comparison,
            reference_position,
        } => translation::compare_frames(
            &reference,
            &comparison,
            reference_position.expected_vertical_direction(),
        ),
        Command::Live { device } => session::run_interactive(device),
    }
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::Parser;
    use deskeye::translation::ExpectedVerticalDirection;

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
            ("sitting", ExpectedVerticalDirection::Down),
            ("standing", ExpectedVerticalDirection::Up),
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
    fn live_defaults_to_camera_zero_and_accepts_a_device_index() {
        let default_cli = Cli::try_parse_from(["deskeye", "live"]).unwrap();
        assert!(matches!(default_cli.command, Command::Live { device: 0 }));

        let selected_cli = Cli::try_parse_from(["deskeye", "live", "--device", "2"]).unwrap();
        assert!(matches!(selected_cli.command, Command::Live { device: 2 }));
    }
}
