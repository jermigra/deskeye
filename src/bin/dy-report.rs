use std::{
    collections::BTreeMap,
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

use clap::Parser;
use deskeye::translation_detection::{
    analysis,
    frame::PreparedFrame,
    types::{self, ExpectedVerticalDirection, FrameAnalysis, TileMeasurement},
};

#[derive(Debug, Parser)]
#[command(
    name = "dy-report",
    about = "Evaluate vertical translation across labeled desk-position frames"
)]
struct Cli {
    /// Directory containing sitting/standing image frames.
    #[arg(long, default_value = "tests/fixtures/local", value_name = "DIR")]
    frames_dir: PathBuf,

    /// CSV report path.
    #[arg(long, default_value = "dy-report.csv", value_name = "FILE")]
    output: PathBuf,

    /// Optional detailed CSV containing every pair's tile measurements.
    #[arg(long, value_name = "FILE")]
    tile_output: Option<PathBuf>,

    /// Pooled profile-response percentile for the optional diagnostic filter (0-100).
    #[arg(
        long,
        default_value_t = 40,
        value_parser = clap::value_parser!(u8).range(0..=100),
        value_name = "PERCENTILE"
    )]
    response_percentile: u8,

    /// CSV report path for the optional response-filtered measurements.
    #[arg(long, default_value = "dy-filtered-report.csv", value_name = "FILE")]
    filtered_output: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

    fn expected_vertical_direction(self) -> ExpectedVerticalDirection {
        match self {
            Self::Sitting => ExpectedVerticalDirection::Down,
            Self::Standing => ExpectedVerticalDirection::Up,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Expected {
    NearZero,
    LargeMagnitude,
}

impl Expected {
    fn as_str(self) -> &'static str {
        match self {
            Self::NearZero => "near_zero",
            Self::LargeMagnitude => "large_abs_dy",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Expected,
    FalsePositive,
    FalseNegative,
    WrongDirection,
    Unavailable,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Expected => "expected",
            Self::FalsePositive => "false_positive_same_position",
            Self::FalseNegative => "missed_transition",
            Self::WrongDirection => "wrong_direction",
            Self::Unavailable => "unavailable",
        }
    }
}

struct Frame {
    path: PathBuf,
    position: Position,
    prepared: PreparedFrame,
}

struct PairIndices {
    reference: usize,
    comparison: usize,
    expected: Expected,
}

struct PairResult {
    reference: String,
    comparison: String,
    reference_position: Position,
    comparison_position: Position,
    expected: Expected,
    dy: Option<f64>,
    expected_sign_support_weight: f64,
    opposite_sign_support_weight: f64,
    confidence: f64,
    has_vertical_shift: Option<bool>,
    supporting_tiles: usize,
    tile_count: usize,
    support_weight: f64,
    potential_support_weight: f64,
    median_2d_dy: Option<f64>,
    median_profile_response: Option<f64>,
    tiles: Vec<TileMeasurement>,
    status: Status,
}

struct ResponseCutoff {
    percentile: usize,
    response: Option<f64>,
}

struct FilteredPairResult {
    pair_index: usize,
    percentile: usize,
    response_cutoff: Option<f64>,
    retained_tiles: usize,
    dy: Option<f64>,
}

struct ImageProblem {
    path: String,
    problematic_pairs: usize,
    total_pairs: usize,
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

    let pairs = all_pair_indices(&frames);
    let mut results = Vec::with_capacity(pairs.len());
    for pair in pairs {
        let reference = &frames[pair.reference];
        let comparison = &frames[pair.comparison];
        let analysis = analysis::analyze_frames(
            &reference.prepared,
            &comparison.prepared,
            reference.position.expected_vertical_direction(),
        )
        .map_err(|error| {
            io::Error::other(format!(
                "failed comparing '{}' and '{}': {error}",
                reference.path.display(),
                comparison.path.display()
            ))
        })?;

        results.push(PairResult::new(
            reference,
            comparison,
            pair.expected,
            analysis,
        ));
    }

    classify_results(&mut results);
    let (response_cutoff, filtered_results) =
        response_filter(&results, usize::from(cli.response_percentile));

    write_csv(&cli.output, &results)?;
    if let Some(tile_output) = &cli.tile_output {
        write_tile_csv(tile_output, &results)?;
    }
    write_filtered_csv(&cli.filtered_output, &results, &filtered_results)?;
    print_summary(
        &results,
        sitting_count,
        standing_count,
        skipped_unlabeled,
        &cli,
        &response_cutoff,
        &filtered_results,
    );

    Ok(())
}

impl PairResult {
    fn new(
        reference: &Frame,
        comparison: &Frame,
        expected: Expected,
        analysis: FrameAnalysis,
    ) -> Self {
        let (expected_sign_support_weight, opposite_sign_support_weight) =
            signed_support_weights(&analysis.tiles, reference.position);

        Self {
            reference: reference.path.display().to_string(),
            comparison: comparison.path.display().to_string(),
            reference_position: reference.position,
            comparison_position: comparison.position,
            expected,
            dy: analysis.dy,
            expected_sign_support_weight,
            opposite_sign_support_weight,
            confidence: analysis.confidence,
            has_vertical_shift: analysis.has_vertical_shift,
            supporting_tiles: analysis.supporting_tiles,
            tile_count: analysis.tiles.len(),
            support_weight: analysis.support_weight,
            potential_support_weight: analysis.potential_support_weight,
            median_2d_dy: analysis.median_2d_dy,
            median_profile_response: analysis.median_profile_response,
            tiles: analysis.tiles,
            status: Status::Unavailable,
        }
    }
}

fn discover_frames(directory: &Path) -> Result<(Vec<Frame>, usize), Box<dyn Error>> {
    let mut paths = Vec::new();
    collect_file_paths(directory, &mut paths)?;
    paths.sort();

    let mut frames = Vec::new();
    let mut skipped_unlabeled = 0;
    for path in paths {
        if !is_supported_image(&path) {
            continue;
        }
        let Some(position) = position_from_path(&path) else {
            skipped_unlabeled += 1;
            eprintln!(
                "Skipping image without sitting/standing filename label: {}",
                path.display()
            );
            continue;
        };

        let prepared = PreparedFrame::load(&path).map_err(|error| {
            io::Error::other(format!("failed loading '{}': {error}", path.display()))
        })?;
        frames.push(Frame {
            path,
            position,
            prepared,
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
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            collect_file_paths(&path, paths)?;
        } else if file_type.is_file() {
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

fn all_pair_indices(frames: &[Frame]) -> Vec<PairIndices> {
    let mut pairs = Vec::with_capacity(frames.len() * (frames.len() - 1) / 2);
    for first in 0..frames.len() {
        for second in first + 1..frames.len() {
            let first_position = frames[first].position;
            let second_position = frames[second].position;
            if first_position == second_position {
                pairs.push(PairIndices {
                    reference: first,
                    comparison: second,
                    expected: Expected::NearZero,
                });
            } else {
                let (reference, comparison) = if first_position == Position::Sitting {
                    (first, second)
                } else {
                    (second, first)
                };
                pairs.push(PairIndices {
                    reference,
                    comparison,
                    expected: Expected::LargeMagnitude,
                });
            }
        }
    }
    pairs
}

fn classify_results(results: &mut [PairResult]) {
    for result in results {
        result.status = classify_dy(result.dy, result.expected, result.reference_position);
    }
}

fn classify_dy(dy: Option<f64>, expected: Expected, reference_position: Position) -> Status {
    let threshold = types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX;
    match (dy, expected) {
        (None, _) => Status::Unavailable,
        (Some(dy), _) if !dy.is_finite() => Status::Unavailable,
        (Some(dy), Expected::NearZero) if dy.abs() >= threshold => Status::FalsePositive,
        (Some(dy), Expected::LargeMagnitude) if dy.abs() < threshold => Status::FalseNegative,
        (Some(dy), Expected::LargeMagnitude)
            if dy.is_sign_positive() != (reference_position == Position::Sitting) =>
        {
            Status::WrongDirection
        }
        (Some(_), _) => Status::Expected,
    }
}

fn signed_support_weights(tiles: &[TileMeasurement], reference_position: Position) -> (f64, f64) {
    let expected_positive = reference_position == Position::Sitting;
    let mut expected = 0.0;
    let mut opposite = 0.0;
    for tile in tiles {
        let Some(dy) = tile.profile_dy else {
            continue;
        };
        if !dy.is_finite()
            || dy.abs() < types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX
            || !tile.weight.is_finite()
            || tile.weight <= 0.0
        {
            continue;
        }
        let weight = tile.weight * tile.overlap_confidence_weight;
        if dy.is_sign_positive() == expected_positive {
            expected += weight;
        } else {
            opposite += weight;
        }
    }
    (expected, opposite)
}

fn median(values: &mut [f64]) -> Option<f64> {
    let mut finite_values: Vec<_> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if finite_values.is_empty() {
        return None;
    }
    finite_values.sort_by(f64::total_cmp);
    let middle = finite_values.len() / 2;
    Some(if finite_values.len().is_multiple_of(2) {
        (finite_values[middle - 1] + finite_values[middle]) / 2.0
    } else {
        finite_values[middle]
    })
}

fn weighted_median(values: &[(f64, f64)]) -> Option<f64> {
    let mut sorted: Vec<_> = values
        .iter()
        .copied()
        .filter(|(value, weight)| value.is_finite() && weight.is_finite() && *weight > 0.0)
        .collect();
    if sorted.is_empty() {
        return None;
    }
    sorted.sort_by(|left, right| left.0.total_cmp(&right.0));
    let total_weight = sorted.iter().map(|(_, weight)| *weight).sum::<f64>();
    let half_weight = total_weight / 2.0;
    let mut cumulative_weight = 0.0;
    for (index, (value, weight)) in sorted.iter().enumerate() {
        cumulative_weight += weight;
        if cumulative_weight > half_weight {
            return Some(*value);
        }
        if (cumulative_weight - half_weight).abs() <= f64::EPSILON * total_weight.max(1.0) {
            let next_value = sorted
                .iter()
                .skip(index + 1)
                .find(|(_, next_weight)| *next_weight > 0.0)
                .map(|(next_value, _)| *next_value)
                .unwrap_or(*value);
            return Some((*value + next_value) / 2.0);
        }
    }
    sorted.last().map(|(value, _)| *value)
}

fn write_csv(path: &Path, results: &[PairResult]) -> Result<(), Box<dyn Error>> {
    let mut writer = csv::Writer::from_path(path)?;
    writer.write_record([
        "reference",
        "comparison",
        "reference_position",
        "comparison_position",
        "expected",
        "profile_weighted_dy_px",
        "abs_profile_weighted_dy_px",
        "meaningful_shift",
        "reference_expected_sign_support_weight",
        "reference_opposite_sign_support_weight",
        "confidence_score",
        "supporting_tiles",
        "tile_count",
        "support_weight",
        "potential_support_weight",
        "median_2d_dy_diagnostic_px",
        "median_profile_response",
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
            result
                .has_vertical_shift
                .map(|value| value.to_string())
                .unwrap_or_default(),
            format!("{:.5}", result.expected_sign_support_weight),
            format!("{:.5}", result.opposite_sign_support_weight),
            format!("{:.4}", result.confidence),
            result.supporting_tiles.to_string(),
            result.tile_count.to_string(),
            format!("{:.5}", result.support_weight),
            format!("{:.5}", result.potential_support_weight),
            format_option(result.median_2d_dy, 3),
            format_option(result.median_profile_response, 5),
            result.status.as_str().to_owned(),
        ])?;
    }

    writer.flush()?;
    Ok(())
}

fn write_tile_csv(path: &Path, results: &[PairResult]) -> Result<(), Box<dyn Error>> {
    let mut writer = csv::Writer::from_path(path)?;
    writer.write_record([
        "reference",
        "comparison",
        "expected",
        "tile_row",
        "tile_column",
        "tile_x",
        "tile_y",
        "dx_2d_px",
        "dy_2d_diagnostic_px",
        "response_2d_diagnostic",
        "profile_dy_px",
        "effective_dy_vote_px",
        "profile_response",
        "location_weight",
        "dx_weight",
        "profile_response_weight",
        "estimate_weight",
        "dy_estimate_weight",
        "overlap_confidence_weight",
        "profile_strips",
        "supports_result",
    ])?;

    for pair in results {
        for tile in &pair.tiles {
            let strip_details = tile
                .profile_strips
                .iter()
                .map(|strip| {
                    format!(
                        "{}:{}:{}:{}:{}:{:.5}:{:.5}",
                        strip.index + 1,
                        strip.x,
                        strip.width,
                        format_option(strip.profile_dy, 3),
                        format_option(strip.profile_response, 5),
                        strip.response_weight,
                        strip.estimate_weight
                    )
                })
                .collect::<Vec<_>>()
                .join(";");
            writer.write_record([
                pair.reference.clone(),
                pair.comparison.clone(),
                pair.expected.as_str().to_owned(),
                (tile.row + 1).to_string(),
                (tile.column + 1).to_string(),
                tile.x.to_string(),
                tile.y.to_string(),
                format!("{:.3}", tile.dx),
                format!("{:.3}", tile.dy),
                format!("{:.5}", tile.response),
                format_option(tile.profile_dy, 3),
                format_option(tile.dy_vote, 3),
                format_option(tile.profile_response, 5),
                format!("{:.5}", tile.location_weight),
                format!("{:.5}", tile.dx_weight),
                format!("{:.5}", tile.profile_response_weight),
                format!("{:.5}", tile.weight),
                format!("{:.5}", tile.dy_estimate_weight),
                format!("{:.5}", tile.overlap_confidence_weight),
                strip_details,
                tile.supports_result.to_string(),
            ])?;
        }
    }

    writer.flush()?;
    Ok(())
}

fn response_filter(
    results: &[PairResult],
    percentile: usize,
) -> (ResponseCutoff, Vec<FilteredPairResult>) {
    let mut all_responses: Vec<_> = results
        .iter()
        .flat_map(|pair| {
            pair.tiles
                .iter()
                .filter(|tile| tile.supports_result)
                .filter_map(|tile| tile.profile_response)
        })
        .filter(|response| response.is_finite())
        .collect();
    all_responses.sort_by(f64::total_cmp);
    let response_cutoff = if all_responses.is_empty() {
        None
    } else {
        let rank = (percentile * all_responses.len()).div_ceil(100);
        Some(all_responses[rank.saturating_sub(1).min(all_responses.len() - 1)])
    };
    let cutoff = ResponseCutoff {
        percentile,
        response: response_cutoff,
    };

    let mut filtered = Vec::with_capacity(results.len());
    for (pair_index, pair) in results.iter().enumerate() {
        let retained: Vec<_> = pair
            .tiles
            .iter()
            .filter(|tile| tile.supports_result)
            .filter(|tile| tile.dy_vote.is_some_and(f64::is_finite))
            .filter(|tile| match cutoff.response {
                Some(response_cutoff) => tile
                    .profile_response
                    .is_some_and(|response| response.is_finite() && response >= response_cutoff),
                None => false,
            })
            .collect();
        let values: Vec<_> = retained
            .iter()
            .filter_map(|tile| tile.dy_vote.map(|dy| (dy, tile.dy_estimate_weight)))
            .collect();

        filtered.push(FilteredPairResult {
            pair_index,
            percentile: cutoff.percentile,
            response_cutoff: cutoff.response,
            retained_tiles: retained.len(),
            dy: weighted_median(&values),
        });
    }

    (cutoff, filtered)
}

fn write_filtered_csv(
    path: &Path,
    pairs: &[PairResult],
    filtered: &[FilteredPairResult],
) -> Result<(), Box<dyn Error>> {
    let mut writer = csv::Writer::from_path(path)?;
    writer.write_record([
        "reference",
        "comparison",
        "expected",
        "profile_response_percentile",
        "response_cutoff",
        "retained_supporting_tiles",
        "filtered_weighted_dy_px",
        "filtered_abs_weighted_dy_px",
        "shift_threshold_px",
        "meaningful_shift_at_threshold",
    ])?;

    for result in filtered {
        let pair = &pairs[result.pair_index];
        writer.write_record([
            pair.reference.clone(),
            pair.comparison.clone(),
            pair.expected.as_str().to_owned(),
            result.percentile.to_string(),
            format_option(result.response_cutoff, 6),
            result.retained_tiles.to_string(),
            format_option(result.dy, 3),
            format_option(result.dy.map(f64::abs), 3),
            format!("{:.1}", types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX),
            result
                .dy
                .map(|dy| (dy.abs() >= types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX).to_string())
                .unwrap_or_default(),
        ])?;
    }

    writer.flush()?;
    Ok(())
}

fn print_summary(
    results: &[PairResult],
    sitting_count: usize,
    standing_count: usize,
    skipped_unlabeled: usize,
    cli: &Cli,
    cutoff: &ResponseCutoff,
    filtered: &[FilteredPairResult],
) {
    let same: Vec<_> = results
        .iter()
        .filter(|result| result.expected == Expected::NearZero)
        .collect();
    let transitions: Vec<_> = results
        .iter()
        .filter(|result| result.expected == Expected::LargeMagnitude)
        .collect();

    let same_median_dy = median_abs_dy(&same);
    let transition_median_dy = median_abs_dy(&transitions);
    let same_confidence = median_confidence(&same);
    let transition_confidence = median_confidence(&transitions);

    println!(
        "dy-report — {} images ({} sitting, {} standing), {} pairs",
        sitting_count + standing_count,
        sitting_count,
        standing_count,
        results.len()
    );
    println!(
        "Algorithm: direction-aware profile weighted median; {:.1} px shift threshold; confidence is separate.",
        types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX
    );
    println!(
        "Expected direction: sitting reference favors positive dy; standing reference favors negative dy. Opposite-sign tile votes are zeroed before aggregation."
    );
    println!("Median |dy|:");
    println!(
        "  Same position:       {} (median confidence {})",
        format_option(same_median_dy, 2),
        format_option(same_confidence, 3)
    );
    println!(
        "  Sitting → standing:  {} (median confidence {})",
        format_option(transition_median_dy, 2),
        format_option(transition_confidence, 3)
    );

    let false_positives = results
        .iter()
        .filter(|result| result.status == Status::FalsePositive)
        .count();
    let false_negatives = results
        .iter()
        .filter(|result| result.status == Status::FalseNegative)
        .count();
    let unavailable = results
        .iter()
        .filter(|result| result.status == Status::Unavailable)
        .count();
    println!(
        "At |dy| >= {:.1}px: {false_positives} false shifts, {false_negatives} missed transitions, {unavailable} unavailable.",
        types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX
    );
    println!("Most problematic images (ranked by non-expected pair results):");
    print_problematic_images(results, Position::Sitting);
    print_problematic_images(results, Position::Standing);

    let transition_expected_sign_weight = transitions
        .iter()
        .map(|result| result.expected_sign_support_weight)
        .sum::<f64>();
    let transition_opposite_sign_weight = transitions
        .iter()
        .map(|result| result.opposite_sign_support_weight)
        .sum::<f64>();
    println!(
        "Raw meaningful tile evidence for transitions: expected-sign weight {:.3}, opposite-sign weight {:.3}.",
        transition_expected_sign_weight,
        transition_opposite_sign_weight
    );

    let retained_total: usize = filtered.iter().map(|row| row.retained_tiles).sum();
    let total_tile_estimates: usize = results.iter().map(|pair| pair.tile_count).sum();
    let same_filtered = median_filtered_abs_dy(filtered, results, Expected::NearZero);
    let transitions_filtered = median_filtered_abs_dy(filtered, results, Expected::LargeMagnitude);
    println!(
        "Optional response check: P{} cutoff {}; retained {retained_total}/{total_tile_estimates} supporting tile estimates.",
        cutoff.percentile,
        format_option(cutoff.response, 4)
    );
    println!(
        "  Filtered median |dy|: same-position {}, sitting→standing {}.",
        format_option(same_filtered, 2),
        format_option(transitions_filtered, 2)
    );
    if skipped_unlabeled > 0 {
        println!("Skipped {skipped_unlabeled} unlabeled image(s).");
    }
    println!(
        "CSV: pairs {}; filtered {}; pair and tile reports retain raw signed tile measurements alongside effective votes.",
        cli.output.display(),
        cli.filtered_output.display()
    );
    if let Some(tile_output) = &cli.tile_output {
        println!("Tile details: {}", tile_output.display());
    }
    println!("Note: pairs reuse images, so pair-level counts are exploratory.");
}

fn print_problematic_images(results: &[PairResult], position: Position) {
    println!("  {}:", position.as_str());
    let images = most_problematic_images(results, position);
    if images.is_empty() {
        println!("    none");
        return;
    }

    for (index, image) in images.iter().enumerate() {
        println!(
            "    {}. {} ({}/{})",
            index + 1,
            image.path,
            image.problematic_pairs,
            image.total_pairs
        );
    }
}

fn most_problematic_images(results: &[PairResult], position: Position) -> Vec<ImageProblem> {
    let mut counts = BTreeMap::<&str, (usize, usize)>::new();
    for result in results {
        for (path, image_position) in [
            (result.reference.as_str(), result.reference_position),
            (result.comparison.as_str(), result.comparison_position),
        ] {
            if image_position != position {
                continue;
            }

            let (problematic_pairs, total_pairs) = counts.entry(path).or_default();
            *total_pairs += 1;
            if result.status != Status::Expected {
                *problematic_pairs += 1;
            }
        }
    }

    let mut images: Vec<_> = counts
        .into_iter()
        .filter(|(_, (problematic_pairs, _))| *problematic_pairs > 0)
        .map(|(path, (problematic_pairs, total_pairs))| ImageProblem {
            path: path.to_owned(),
            problematic_pairs,
            total_pairs,
        })
        .collect();
    images.sort_by(|left, right| {
        right
            .problematic_pairs
            .cmp(&left.problematic_pairs)
            .then_with(|| left.path.cmp(&right.path))
    });
    images.truncate(10);
    images
}

fn median_abs_dy(results: &[&PairResult]) -> Option<f64> {
    let mut values: Vec<_> = results
        .iter()
        .filter_map(|result| result.dy.map(f64::abs))
        .collect();
    median(&mut values)
}

fn median_confidence(results: &[&PairResult]) -> Option<f64> {
    let mut values: Vec<_> = results.iter().map(|result| result.confidence).collect();
    median(&mut values)
}

fn median_filtered_abs_dy(
    filtered: &[FilteredPairResult],
    pairs: &[PairResult],
    expected: Expected,
) -> Option<f64> {
    let mut values: Vec<_> = filtered
        .iter()
        .filter(|row| pairs[row.pair_index].expected == expected)
        .filter_map(|row| row.dy.map(f64::abs))
        .collect();
    median(&mut values)
}

fn format_option(value: Option<f64>, precision: usize) -> String {
    value
        .map(|value| format!("{value:.precision$}"))
        .unwrap_or_else(|| "n/a".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(
            position_from_path(Path::new("from_video/sitting-video-frame-007.jpg")),
            Some(Position::Sitting)
        );
        assert_eq!(position_from_path(Path::new("camera.jpg")), None);
    }

    #[test]
    fn enumerates_unique_pairs_and_orders_cross_position_sitting_first() {
        let frames = vec![
            test_frame(Position::Sitting),
            test_frame(Position::Sitting),
            test_frame(Position::Standing),
            test_frame(Position::Standing),
        ];
        let pairs = all_pair_indices(&frames);
        assert_eq!(pairs.len(), 6);
        assert_eq!(
            pairs
                .iter()
                .filter(|pair| pair.expected == Expected::NearZero)
                .count(),
            2
        );
        for pair in pairs
            .iter()
            .filter(|pair| pair.expected == Expected::LargeMagnitude)
        {
            assert_eq!(frames[pair.reference].position, Position::Sitting);
            assert_eq!(frames[pair.comparison].position, Position::Standing);
        }
    }

    #[test]
    fn fixed_threshold_prioritizes_false_shift_detection() {
        let threshold = types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX;
        let mut results = vec![
            test_result(Expected::NearZero, Some(threshold - 0.1)),
            test_result(Expected::NearZero, Some(threshold)),
            test_result(Expected::LargeMagnitude, Some(threshold - 0.1)),
            test_result(Expected::LargeMagnitude, Some(threshold)),
            test_result(Expected::LargeMagnitude, Some(-threshold - 2.0)),
            test_result(Expected::LargeMagnitude, None),
        ];
        classify_results(&mut results);
        assert_eq!(results[0].status, Status::Expected);
        assert_eq!(results[1].status, Status::FalsePositive);
        assert_eq!(results[2].status, Status::FalseNegative);
        assert_eq!(results[3].status, Status::Expected);
        assert_eq!(results[4].status, Status::WrongDirection);
        assert_eq!(results[5].status, Status::Unavailable);
    }

    #[test]
    fn transition_direction_classification_follows_reference_position() {
        assert_eq!(
            classify_dy(Some(-8.0), Expected::LargeMagnitude, Position::Sitting),
            Status::WrongDirection
        );
        assert_eq!(
            classify_dy(Some(-8.0), Expected::LargeMagnitude, Position::Standing),
            Status::Expected
        );
    }

    #[test]
    fn problematic_images_rank_non_expected_pairs_per_position() {
        let results = vec![
            named_result(
                "sitting-a.jpg",
                Position::Sitting,
                "standing-a.jpg",
                Position::Standing,
                Status::FalsePositive,
            ),
            named_result(
                "sitting-a.jpg",
                Position::Sitting,
                "sitting-b.jpg",
                Position::Sitting,
                Status::Unavailable,
            ),
            named_result(
                "sitting-b.jpg",
                Position::Sitting,
                "standing-b.jpg",
                Position::Standing,
                Status::Expected,
            ),
            named_result(
                "sitting-c.jpg",
                Position::Sitting,
                "standing-a.jpg",
                Position::Standing,
                Status::WrongDirection,
            ),
        ];

        let sitting = most_problematic_images(&results, Position::Sitting);
        assert_eq!(sitting.len(), 3);
        assert_eq!(sitting[0].path, "sitting-a.jpg");
        assert_eq!(sitting[0].problematic_pairs, 2);
        assert_eq!(sitting[0].total_pairs, 2);
        // The unavailable pair also counts against sitting-b, not just sitting-a.
        assert_eq!(sitting[1].path, "sitting-b.jpg");
        assert_eq!(sitting[1].problematic_pairs, 1);
        assert_eq!(sitting[1].total_pairs, 2);
        assert_eq!(sitting[2].path, "sitting-c.jpg");
        assert_eq!(sitting[2].problematic_pairs, 1);
        assert_eq!(sitting[2].total_pairs, 1);

        let standing = most_problematic_images(&results, Position::Standing);
        assert_eq!(standing.len(), 1);
        assert_eq!(standing[0].path, "standing-a.jpg");
        assert_eq!(standing[0].problematic_pairs, 2);
    }

    #[test]
    fn problematic_image_list_is_limited_to_ten_with_stable_ties() {
        let results: Vec<_> = (0..11)
            .map(|index| {
                named_result(
                    &format!("sitting-{index:02}.jpg"),
                    Position::Sitting,
                    &format!("standing-{index:02}.jpg"),
                    Position::Standing,
                    Status::FalsePositive,
                )
            })
            .collect();

        let sitting = most_problematic_images(&results, Position::Sitting);

        assert_eq!(sitting.len(), 10);
        assert_eq!(sitting[0].path, "sitting-00.jpg");
        assert_eq!(sitting[9].path, "sitting-09.jpg");
    }

    #[test]
    fn reference_position_selects_expected_vertical_direction() {
        assert_eq!(
            Position::Sitting.expected_vertical_direction(),
            ExpectedVerticalDirection::Down
        );
        assert_eq!(
            Position::Standing.expected_vertical_direction(),
            ExpectedVerticalDirection::Up
        );
    }

    #[test]
    fn weighted_median_uses_tile_weights() {
        assert_eq!(weighted_median(&[(10.0, 1.0), (20.0, 3.0)]), Some(20.0));
        assert_eq!(weighted_median(&[(-12.0, 1.0), (12.0, 1.0)]), Some(0.0));
        assert_eq!(weighted_median(&[(10.0, 0.0)]), None);
    }

    #[test]
    fn response_filter_uses_supporting_tiles_and_requested_percentile() {
        let pair = test_pair_result(
            Expected::LargeMagnitude,
            Some(16.0),
            vec![
                test_tile(10.0, 0.2, true),
                test_tile(16.0, 0.5, true),
                test_tile(18.0, 0.8, true),
                test_tile(-40.0, 0.99, false),
            ],
        );
        let (cutoff, filtered) = response_filter(&[pair], 50);
        assert_eq!(cutoff.percentile, 50);
        assert_eq!(cutoff.response, Some(0.5));
        assert_eq!(filtered[0].retained_tiles, 2);
        assert_eq!(filtered[0].dy, Some(18.0));
    }

    #[test]
    fn response_filter_handles_pairs_without_usable_profiles() {
        let pair = test_pair_result(Expected::NearZero, None, Vec::new());
        let (cutoff, filtered) = response_filter(&[pair], 20);
        assert_eq!(cutoff.response, None);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].retained_tiles, 0);
        assert_eq!(filtered[0].dy, None);
    }

    #[test]
    fn response_filter_aggregates_neutralized_votes_not_raw_profile_shifts() {
        let mut wrong_direction = test_tile(-12.0, 0.95, true);
        wrong_direction.dy_vote = Some(0.0);
        wrong_direction.dy_estimate_weight = 0.6;
        let pair = test_pair_result(Expected::NearZero, Some(0.0), vec![wrong_direction]);

        let (_, filtered) = response_filter(&[pair], 0);

        assert_eq!(filtered[0].retained_tiles, 1);
        assert_eq!(filtered[0].dy, Some(0.0));
    }

    fn test_frame(position: Position) -> Frame {
        Frame {
            path: PathBuf::new(),
            position,
            prepared: PreparedFrame::from_mat(
                &opencv::core::Mat::new_rows_cols_with_default(
                    2,
                    2,
                    opencv::core::CV_8UC1,
                    opencv::core::Scalar::all(0.0),
                )
                .unwrap(),
            )
            .unwrap(),
        }
    }

    fn test_result(expected: Expected, dy: Option<f64>) -> PairResult {
        test_pair_result(expected, dy, Vec::new())
    }

    fn named_result(
        reference: &str,
        reference_position: Position,
        comparison: &str,
        comparison_position: Position,
        status: Status,
    ) -> PairResult {
        let mut result = test_result(Expected::NearZero, Some(0.0));
        result.reference = reference.to_owned();
        result.reference_position = reference_position;
        result.comparison = comparison.to_owned();
        result.comparison_position = comparison_position;
        result.status = status;
        result
    }

    fn test_pair_result(
        expected: Expected,
        dy: Option<f64>,
        tiles: Vec<TileMeasurement>,
    ) -> PairResult {
        PairResult {
            reference: "reference.jpg".to_owned(),
            comparison: "comparison.jpg".to_owned(),
            reference_position: Position::Sitting,
            comparison_position: Position::Standing,
            expected,
            dy,
            expected_sign_support_weight: 0.0,
            opposite_sign_support_weight: 0.0,
            confidence: 0.5,
            has_vertical_shift: dy.map(|dy| dy.abs() >= types::MIN_MEANINGFUL_VERTICAL_SHIFT_PX),
            supporting_tiles: tiles.iter().filter(|tile| tile.supports_result).count(),
            tile_count: tiles.len(),
            support_weight: 0.5,
            potential_support_weight: 1.0,
            median_2d_dy: None,
            median_profile_response: None,
            tiles,
            status: Status::Unavailable,
        }
    }

    fn test_tile(dy: f64, response: f64, supports_result: bool) -> TileMeasurement {
        TileMeasurement {
            row: 0,
            column: 0,
            x: 0,
            y: 0,
            dx: 0.0,
            dy: 0.0,
            response: 0.0,
            profile_dy: Some(dy),
            dy_vote: Some(dy),
            profile_response: Some(response),
            profile_strips: Vec::new(),
            location_weight: 1.0,
            dx_weight: 1.0,
            profile_response_weight: response,
            weight: response,
            dy_estimate_weight: response,
            overlap_confidence_weight: 1.0,
            supports_result,
        }
    }
}
