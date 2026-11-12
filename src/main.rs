use std::{error::Error, path::PathBuf};

use clap::{Parser, Subcommand, ValueEnum};
use deskeye::translation;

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
            } = cli.command;
            assert_eq!(reference_position.expected_vertical_direction(), expected);
        }
    }
}
