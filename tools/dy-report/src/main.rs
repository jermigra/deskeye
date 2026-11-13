use std::{
    collections::BTreeMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

use clap::Parser;
use deskeye_engine::{Analysis, ImagesLoaded, VerticalPixelDirection};
use opencv::{core::Mat, imgcodecs, prelude::MatTraitConst};

const SHIFT_THRESHOLD_PX: f64 = 3.0;

#[derive(Debug, Parser)]
#[command(
    name = "dy-report",
    about = "Evaluate vertical translation across labeled desk-position frames"
)]
struct Cli {
    /// Directory containing sitting/standing image frames.
    #[arg(long, default_value = "tests/fixtures/local", value_name = "DIR")]
    frames_dir: PathBuf,

    /// Pair-level CSV report path.
    #[arg(long, default_value = "dy-report.csv", value_name = "FILE")]
    output: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Position {
    Sitting,
    Standing,
}

impl Position {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sitting => "sitting",
            Self::Standing => "standing",
        }
    }

    fn expected_vertical_direction(self) -> VerticalPixelDirection {
        match self {
            Self::Sitting => VerticalPixelDirection::Down,
            Self::Standing => VerticalPixelDirection::Up,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    NearZero,
    Transition,
}

impl Expected {
    fn as_str(self) -> &'static str {
        match self {
            Self::NearZero => "near_zero",
            Self::Transition => "transition",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Expected,
    FalsePositive,
    MissedTransition,
    WrongDirection,
    Unavailable,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Expected => "expected",
            Self::FalsePositive => "false_positive_same_position",
            Self::MissedTransition => "missed_transition",
            Self::WrongDirection => "wrong_direction",
            Self::Unavailable => "unavailable",
        }
    }
}

struct Frame {
    path: PathBuf,
    position: Position,
    image: Mat,
}

struct PairResult {
    reference: String,
    comparison: String,
    reference_position: Position,
    comparison_position: Position,
    expected: Expected,
    dy: Option<f64>,
    confidence: f64,
    status: Status,
}

fn main() -> Result<(), Box<dyn Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();
    let started = Instant::now();
    let result = run();
    eprintln!(
        "Total execution duration: {:.3} seconds",
        started.elapsed().as_secs_f64()
    );
    result
}

fn run() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    let (frames, skipped_unlabeled) = discover_frames(&cli.frames_dir)?;
    let sitting_count = frames
        .iter()
        .filter(|frame| frame.position == Position::Sitting)
        .count();
    let standing_count = frames.len() - sitting_count;
    if sitting_count < 2 || standing_count < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "need at least two labeled images for both sitting and standing",
        )
        .into());
    }

    let mut results = Vec::new();
    for (reference, comparison, expected) in all_pair_indices(&frames) {
        let reference_frame = &frames[reference];
        let comparison_frame = &frames[comparison];
        let estimate =
            Analysis::<ImagesLoaded>::from_mats(&reference_frame.image, &comparison_frame.image)?
                .analyze(reference_frame.position.expected_vertical_direction())?;
        let estimate = estimate.estimate();
        results.push(PairResult {
            reference: reference_frame.path.display().to_string(),
            comparison: comparison_frame.path.display().to_string(),
            reference_position: reference_frame.position,
            comparison_position: comparison_frame.position,
            expected,
            dy: estimate.dy,
            confidence: estimate.confidence,
            status: classify_dy(estimate.dy, expected, reference_frame.position),
        });
    }

    write_csv(&cli.output, &results)?;
    print_summary(
        &results,
        sitting_count,
        standing_count,
        skipped_unlabeled,
        &cli.output,
    );
    Ok(())
}

fn discover_frames(directory: &Path) -> Result<(Vec<Frame>, usize), Box<dyn Error>> {
    let mut paths = Vec::new();
    collect_file_paths(directory, &mut paths)?;
    paths.sort();

    let mut frames = Vec::new();
    let mut skipped_unlabeled = 0;
    for path in paths.into_iter().filter(|path| is_supported_image(path)) {
        let Some(position) = position_from_path(&path) else {
            skipped_unlabeled += 1;
            eprintln!(
                "Skipping image without sitting/standing filename label: {}",
                path.display()
            );
            continue;
        };
        let image = imgcodecs::imread(&path.to_string_lossy(), imgcodecs::IMREAD_COLOR)?;
        if image.empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("failed loading image '{}'", path.display()),
            )
            .into());
        }
        frames.push(Frame {
            path,
            position,
            image,
        });
    }
    if frames.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no labeled image frames found in '{}'", directory.display()),
        )
        .into());
    }
    Ok((frames, skipped_unlabeled))
}

fn collect_file_paths(directory: &Path, paths: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_file_paths(&path, paths)?;
        } else if entry.file_type()?.is_file() {
            paths.push(path);
        }
    }
    Ok(())
}

fn is_supported_image(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png"
            )
        })
}

fn position_from_path(path: &Path) -> Option<Position> {
    let stem = path.file_stem()?.to_string_lossy().to_ascii_lowercase();
    if has_prefix_token(&stem, "sitting") {
        Some(Position::Sitting)
    } else if has_prefix_token(&stem, "standing") {
        Some(Position::Standing)
    } else {
        None
    }
}

fn has_prefix_token(stem: &str, prefix: &str) -> bool {
    stem.strip_prefix(prefix).is_some_and(|suffix| {
        suffix.is_empty() || suffix.starts_with('_') || suffix.starts_with('-')
    })
}

fn all_pair_indices(frames: &[Frame]) -> Vec<(usize, usize, Expected)> {
    let mut pairs = Vec::with_capacity(frames.len() * frames.len().saturating_sub(1));
    for reference in 0..frames.len() {
        for comparison in 0..frames.len() {
            if reference == comparison {
                continue;
            }
            let expected = if frames[reference].position == frames[comparison].position {
                Expected::NearZero
            } else {
                Expected::Transition
            };
            pairs.push((reference, comparison, expected));
        }
    }
    pairs
}

fn classify_dy(dy: Option<f64>, expected: Expected, reference_position: Position) -> Status {
    match (dy, expected) {
        (None, _) => Status::Unavailable,
        (Some(dy), _) if !dy.is_finite() => Status::Unavailable,
        (Some(dy), Expected::NearZero) if dy.abs() >= SHIFT_THRESHOLD_PX => Status::FalsePositive,
        (Some(dy), Expected::Transition) if dy.abs() < SHIFT_THRESHOLD_PX => {
            Status::MissedTransition
        }
        (Some(dy), Expected::Transition)
            if dy.is_sign_positive() != (reference_position == Position::Sitting) =>
        {
            Status::WrongDirection
        }
        (Some(_), _) => Status::Expected,
    }
}

fn write_csv(path: &Path, results: &[PairResult]) -> Result<(), Box<dyn Error>> {
    let mut writer = csv::Writer::from_path(path)?;
    writer.write_record([
        "reference",
        "comparison",
        "reference_position",
        "comparison_position",
        "expected",
        "dy_px",
        "abs_dy_px",
        "shift_threshold_px",
        "meaningful_shift",
        "confidence",
        "status",
    ])?;
    for result in results {
        writer.write_record([
            result.reference.clone(),
            result.comparison.clone(),
            result.reference_position.as_str().to_owned(),
            result.comparison_position.as_str().to_owned(),
            result.expected.as_str().to_owned(),
            format_option(result.dy, 3),
            format_option(result.dy.map(f64::abs), 3),
            format!("{SHIFT_THRESHOLD_PX:.3}"),
            result
                .dy
                .map(|dy| (dy.abs() >= SHIFT_THRESHOLD_PX).to_string())
                .unwrap_or_default(),
            format!("{:.4}", result.confidence),
            result.status.as_str().to_owned(),
        ])?;
    }
    writer.flush()?;
    Ok(())
}

fn print_summary(
    results: &[PairResult],
    sitting: usize,
    standing: usize,
    skipped: usize,
    output: &Path,
) {
    let mut counts = BTreeMap::<Status, usize>::new();
    for result in results {
        *counts.entry(result.status).or_default() += 1;
    }
    println!(
        "dy-report — {} images ({} sitting, {} standing), {} directed comparisons",
        sitting + standing,
        sitting,
        standing,
        results.len()
    );
    println!(
        "Algorithm: direction-aware weighted median with phase-response-aware horizontal weighting; shift threshold {SHIFT_THRESHOLD_PX:.1} px; confidence is a relative score, not a probability."
    );
    for status in [
        Status::Expected,
        Status::FalsePositive,
        Status::MissedTransition,
        Status::WrongDirection,
        Status::Unavailable,
    ] {
        println!(
            "  {}: {}",
            status.as_str(),
            counts.get(&status).copied().unwrap_or(0)
        );
    }
    if skipped > 0 {
        println!("Skipped {skipped} unlabeled image(s).");
    }
    println!("Pair report: {}", output.display());
    println!(
        "Note: comparisons include both reference directions and reuse images; results are exploratory and correlated."
    );
}

fn format_option(value: Option<f64>, precision: usize) -> String {
    value
        .map(|value| format!("{value:.precision$}"))
        .unwrap_or_else(|| "n/a".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[test]
    fn shift_threshold_is_not_a_cli_option() {
        assert!(Cli::try_parse_from(["dy-report", "--shift-threshold-px", "10",]).is_err());
    }

    #[test]
    fn labels_frames_from_filename_prefixes() {
        assert_eq!(
            position_from_path(Path::new("sitting-video-frame-007.jpg")),
            Some(Position::Sitting)
        );
        assert_eq!(
            position_from_path(Path::new("standing_bg_only.jpg")),
            Some(Position::Standing)
        );
        assert_eq!(position_from_path(Path::new("camera.jpg")), None);
    }

    #[test]
    fn enumerates_both_reference_directions_for_every_pair() -> Result<(), Box<dyn Error>> {
        let frames = vec![
            test_frame(Position::Sitting)?,
            test_frame(Position::Sitting)?,
            test_frame(Position::Standing)?,
            test_frame(Position::Standing)?,
        ];
        let pairs = all_pair_indices(&frames);
        assert_eq!(pairs.len(), 12);
        assert_eq!(
            pairs
                .iter()
                .filter(|pair| pair.2 == Expected::NearZero)
                .count(),
            4
        );
        assert_eq!(
            pairs
                .iter()
                .filter(|pair| pair.2 == Expected::Transition)
                .count(),
            8
        );
        let reverse_standing_references = pairs
            .iter()
            .filter(|(reference, _, expected)| {
                *expected == Expected::Transition
                    && frames[*reference].position == Position::Standing
            })
            .count();
        assert_eq!(reverse_standing_references, 4);
        for (reference, comparison, expected) in
            pairs.iter().filter(|pair| pair.2 == Expected::Transition)
        {
            assert_ne!(frames[*reference].position, frames[*comparison].position);
            assert_eq!(*expected, Expected::Transition);
        }
        Ok(())
    }

    #[test]
    fn classifies_misses_false_positives_and_wrong_directions() {
        assert_eq!(
            classify_dy(Some(3.0), Expected::NearZero, Position::Sitting),
            Status::FalsePositive
        );
        assert_eq!(
            classify_dy(Some(2.9), Expected::Transition, Position::Sitting),
            Status::MissedTransition
        );
        assert_eq!(
            classify_dy(Some(-4.0), Expected::Transition, Position::Sitting),
            Status::WrongDirection
        );
        assert_eq!(
            classify_dy(None, Expected::Transition, Position::Sitting),
            Status::Unavailable
        );
    }

    #[test]
    fn fixed_report_threshold_is_three_pixels() {
        assert_eq!(SHIFT_THRESHOLD_PX, 3.0);
        assert_eq!(
            classify_dy(Some(2.99), Expected::NearZero, Position::Standing),
            Status::Expected,
        );
        assert_eq!(
            classify_dy(Some(3.0), Expected::Transition, Position::Sitting),
            Status::Expected,
        );
    }

    fn test_frame(position: Position) -> opencv::Result<Frame> {
        Ok(Frame {
            path: PathBuf::new(),
            position,
            image: Mat::new_rows_cols_with_default(
                8,
                8,
                opencv::core::CV_8UC1,
                opencv::core::Scalar::all(0.0),
            )?,
        })
    }
}
