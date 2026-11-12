use std::{
    error::Error,
    path::{Path, PathBuf},
};

use clap::{Parser, Subcommand, ValueEnum};
use deskeye::translation_detection::{analysis, frame::PreparedFrame, types};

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
    fn expected_vertical_direction(self) -> types::ExpectedVerticalDirection {
        match self {
            Self::Sitting => types::ExpectedVerticalDirection::Down,
            Self::Standing => types::ExpectedVerticalDirection::Up,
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
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    match Cli::parse().command {
        Command::Compare {
            reference,
            comparison,
            reference_position,
        } => compare_frames(
            &reference,
            &comparison,
            reference_position.expected_vertical_direction(),
        ),
        Command::Live { device } => session::run_interactive(device),
    }
}

fn compare_frames(
    reference_path: &Path,
    comparison_path: &Path,
    expected_direction: types::ExpectedVerticalDirection,
) -> Result<(), Box<dyn Error>> {
    let reference = PreparedFrame::load(reference_path)?;
    let comparison = PreparedFrame::load(comparison_path)?;
    let result = analysis::analyze_frames(&reference, &comparison, expected_direction)?;

    tracing::info!(
        expected_direction = ?expected_direction,
        dy = ?result.dy,
        has_vertical_shift = ?result.has_vertical_shift,
        confidence = result.confidence,
        supporting_tiles = result.supporting_tiles,
        tile_count = result.tiles.len(),
        tile_width = result.tile_width,
        tile_height = result.tile_height,
        columns = result.columns,
        rows = result.rows,
        support_weight = result.support_weight,
        potential_support_weight = result.potential_support_weight,
        median_2d_dy = ?result.median_2d_dy,
        median_2d_response = ?result.median_2d_response,
        median_profile_response = ?result.median_profile_response,
        "Frame translation analysis"
    );
    for tile in &result.tiles {
        tracing::debug!(
            row = tile.row + 1,
            column = tile.column + 1,
            x = tile.x,
            y = tile.y,
            dx = tile.dx,
            dy_2d = tile.dy,
            profile_dy = ?tile.profile_dy,
            dy_vote = ?tile.dy_vote,
            profile_response = ?tile.profile_response,
            location_weight = tile.location_weight,
            dx_weight = tile.dx_weight,
            profile_response_weight = tile.profile_response_weight,
            weight = tile.weight,
            dy_estimate_weight = tile.dy_estimate_weight,
            overlap_confidence_weight = tile.overlap_confidence_weight,
            supports_result = tile.supports_result,
            "Tile translation measurement"
        );
        for strip in &tile.profile_strips {
            tracing::trace!(
                row = tile.row + 1,
                column = tile.column + 1,
                strip = strip.index + 1,
                x = strip.x,
                width = strip.width,
                profile_dy = ?strip.profile_dy,
                profile_response = ?strip.profile_response,
                response_weight = strip.response_weight,
                estimate_weight = strip.estimate_weight,
                "Profile strip measurement"
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Cli, Command};
    use clap::Parser;
    use deskeye::translation_detection::types::ExpectedVerticalDirection;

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
