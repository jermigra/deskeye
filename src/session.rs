use std::{
    error::Error,
    io::{self, Write},
    time::Duration,
};

use crossterm::{
    event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers},
    terminal::{disable_raw_mode, enable_raw_mode},
};
use opencv::{
    core::{AlgorithmHint, Mat},
    imgproc,
    prelude::MatTraitConst,
};

use crate::{
    camera,
    translation::{self, ExpectedVerticalDirection},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeskPosition {
    Sitting,
    Standing,
}

impl DeskPosition {
    fn as_str(self) -> &'static str {
        match self {
            Self::Sitting => "sitting",
            Self::Standing => "standing",
        }
    }

    fn opposite(self) -> Self {
        match self {
            Self::Sitting => Self::Standing,
            Self::Standing => Self::Sitting,
        }
    }
}

struct Calibration {
    position: DeskPosition,
    reference_frames: Vec<Mat>,
    capture_elapsed: Duration,
    width: i32,
    height: i32,
}

struct PairMeasurement {
    has_vertical_shift: Option<bool>,
    dy: Option<f64>,
    confidence: f64,
}

struct PositionEstimate {
    position: Option<DeskPosition>,
    sitting_votes: usize,
    standing_votes: usize,
    unavailable_pairs: usize,
    total_pairs: usize,
    median_dy: Option<f64>,
    median_confidence: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UserAction {
    Sample,
    Quit,
}

pub fn run_interactive(device_index: i32) -> Result<(), Box<dyn Error>> {
    let calibration = capture_calibration(device_index)?;
    println!(
        "Calibration captured for {}: {} reference frames in {:.2} seconds from camera {} ({}x{}); frames are held in memory.",
        calibration.position.as_str(),
        calibration.reference_frames.len(),
        calibration.capture_elapsed.as_secs_f64(),
        device_index,
        calibration.width,
        calibration.height,
    );

    loop {
        match wait_for_action()? {
            UserAction::Quit => {
                println!("Exiting.");
                return Ok(());
            }
            UserAction::Sample => {
                println!("Capturing another 2-second sample...");
                match capture_and_estimate(&calibration, device_index) {
                    Ok(estimate) => print_estimate(&estimate),
                    Err(error) => eprintln!(
                        "Sampling failed; calibration is unchanged. Press a key to retry: {error}"
                    ),
                }
            }
        }
    }
}

fn capture_calibration(device_index: i32) -> Result<Calibration, Box<dyn Error>> {
    let position = prompt_for_position()?;
    println!("Capturing the 2-second calibration sample...");
    let capture = camera::capture_batch(device_index)?;
    let first_frame = capture.frames.first().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "camera returned no calibration frames",
        )
    })?;
    let size = first_frame.size()?;
    let reference_frames = to_grayscale_frames(&capture.frames)?;

    Ok(Calibration {
        position,
        reference_frames,
        capture_elapsed: capture.elapsed,
        width: size.width,
        height: size.height,
    })
}

fn prompt_for_position() -> io::Result<DeskPosition> {
    let stdin = io::stdin();
    loop {
        print!("Current desk position [sitting/standing]: ");
        io::stdout().flush()?;

        let mut input = String::new();
        if stdin.read_line(&mut input)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "no desk position was entered",
            ));
        }

        if let Some(position) = parse_position(&input) {
            return Ok(position);
        }

        eprintln!("Please enter either 'sitting' or 'standing'.");
    }
}

fn parse_position(input: &str) -> Option<DeskPosition> {
    match input.trim().to_ascii_lowercase().as_str() {
        "sitting" => Some(DeskPosition::Sitting),
        "standing" => Some(DeskPosition::Standing),
        _ => None,
    }
}

fn capture_and_estimate(
    calibration: &Calibration,
    device_index: i32,
) -> Result<PositionEstimate, Box<dyn Error>> {
    let capture = camera::capture_batch(device_index)?;
    let current_frames = to_grayscale_frames(&capture.frames)?;
    println!(
        "Analyzing {} frame pairs...",
        calibration.reference_frames.len() * current_frames.len()
    );
    estimate_position(calibration, &current_frames)
}

fn to_grayscale_frames(frames: &[Mat]) -> Result<Vec<Mat>, Box<dyn Error>> {
    frames
        .iter()
        .map(|frame| {
            let mut grayscale = Mat::default();
            match frame.channels() {
                1 => frame.copy_to(&mut grayscale)?,
                3 => imgproc::cvt_color(
                    frame,
                    &mut grayscale,
                    imgproc::COLOR_BGR2GRAY,
                    0,
                    AlgorithmHint::ALGO_HINT_DEFAULT,
                )?,
                4 => imgproc::cvt_color(
                    frame,
                    &mut grayscale,
                    imgproc::COLOR_BGRA2GRAY,
                    0,
                    AlgorithmHint::ALGO_HINT_DEFAULT,
                )?,
                channels => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("unsupported camera frame with {channels} color channels"),
                    )
                    .into())
                }
            }
            Ok(grayscale)
        })
        .collect()
}

fn estimate_position(
    calibration: &Calibration,
    current_frames: &[Mat],
) -> Result<PositionEstimate, Box<dyn Error>> {
    let expected_direction = match calibration.position {
        DeskPosition::Sitting => ExpectedVerticalDirection::Down,
        DeskPosition::Standing => ExpectedVerticalDirection::Up,
    };
    let mut measurements =
        Vec::with_capacity(calibration.reference_frames.len() * current_frames.len());

    for reference in &calibration.reference_frames {
        for current in current_frames {
            let analysis =
                translation::analyze_grayscale_frames(reference, current, expected_direction)?;
            measurements.push(PairMeasurement {
                has_vertical_shift: analysis.has_vertical_shift,
                dy: analysis.dy,
                confidence: analysis.confidence,
            });
        }
    }

    Ok(aggregate_measurements(calibration.position, &measurements))
}

fn aggregate_measurements(
    calibrated_position: DeskPosition,
    measurements: &[PairMeasurement],
) -> PositionEstimate {
    let mut sitting_votes = 0;
    let mut standing_votes = 0;
    let mut unavailable_pairs = 0;

    for measurement in measurements {
        let vote = match measurement.has_vertical_shift {
            Some(true) => Some(calibrated_position.opposite()),
            Some(false) => Some(calibrated_position),
            None => None,
        };
        match vote {
            Some(DeskPosition::Sitting) => sitting_votes += 1,
            Some(DeskPosition::Standing) => standing_votes += 1,
            None => unavailable_pairs += 1,
        }
    }

    let position = match sitting_votes.cmp(&standing_votes) {
        std::cmp::Ordering::Greater => Some(DeskPosition::Sitting),
        std::cmp::Ordering::Less => Some(DeskPosition::Standing),
        std::cmp::Ordering::Equal => None,
    };

    PositionEstimate {
        position,
        sitting_votes,
        standing_votes,
        unavailable_pairs,
        total_pairs: measurements.len(),
        median_dy: median(
            &measurements
                .iter()
                .filter_map(|measurement| measurement.dy)
                .collect::<Vec<_>>(),
        ),
        median_confidence: median(
            &measurements
                .iter()
                .map(|measurement| measurement.confidence)
                .collect::<Vec<_>>(),
        ),
    }
}

fn median(values: &[f64]) -> Option<f64> {
    let mut values: Vec<_> = values
        .iter()
        .copied()
        .filter(|value| value.is_finite())
        .collect();
    if values.is_empty() {
        return None;
    }

    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    Some(if values.len() % 2 == 0 {
        (values[middle - 1] + values[middle]) / 2.0
    } else {
        values[middle]
    })
}

fn print_estimate(estimate: &PositionEstimate) {
    let position = estimate
        .position
        .map(DeskPosition::as_str)
        .unwrap_or("uncertain");
    println!("Estimated desk position: {position}");
    println!(
        "Pairwise comparisons: sitting {}, standing {}, unavailable {} (of {}).",
        estimate.sitting_votes,
        estimate.standing_votes,
        estimate.unavailable_pairs,
        estimate.total_pairs,
    );
    println!(
        "Median image shift: {} px; median confidence: {} (relative score, not a probability).",
        format_optional(estimate.median_dy, 2),
        format_optional(estimate.median_confidence, 3),
    );
    println!("The all-to-all comparisons reuse frames; pairwise votes are not independent.");
}

fn format_optional(value: Option<f64>, precision: usize) -> String {
    value
        .map(|value| format!("{value:.precision$}"))
        .unwrap_or_else(|| "unavailable".to_owned())
}

fn wait_for_action() -> Result<UserAction, Box<dyn Error>> {
    print!("\nPress any key to sample again (q, Esc, or Ctrl+C to quit): ");
    io::stdout().flush()?;
    enable_raw_mode()?;

    let key_result = (|| -> io::Result<KeyEvent> {
        loop {
            if let Event::Key(key) = event::read()? {
                if key.kind == KeyEventKind::Press {
                    return Ok(key);
                }
            }
        }
    })();
    let restore_result = disable_raw_mode();
    let key = key_result?;
    restore_result?;
    println!();

    let quit = matches!(key.code, KeyCode::Esc)
        || matches!(key.code, KeyCode::Char('q' | 'Q'))
        || (matches!(key.code, KeyCode::Char('c' | 'C'))
            && key.modifiers.contains(KeyModifiers::CONTROL));
    Ok(if quit {
        UserAction::Quit
    } else {
        UserAction::Sample
    })
}

#[cfg(test)]
mod tests {
    use std::{error::Error, path::Path, time::Duration};

    use opencv::prelude::MatTraitConst;

    use super::{aggregate_measurements, median, parse_position, DeskPosition, PairMeasurement};
    use super::{estimate_position, Calibration};
    use crate::translation;

    #[test]
    fn parses_sitting_and_standing_case_insensitively() {
        assert_eq!(parse_position("sitting\n"), Some(DeskPosition::Sitting));
        assert_eq!(parse_position(" Standing "), Some(DeskPosition::Standing));
        assert_eq!(parse_position("desk"), None);
    }

    #[test]
    fn majority_of_pairwise_votes_selects_the_position() {
        let measurements = [
            measurement(Some(false), Some(0.0)),
            measurement(Some(false), Some(0.5)),
            measurement(Some(false), Some(0.8)),
            measurement(Some(true), Some(12.0)),
            measurement(None, None),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        assert_eq!(estimate.sitting_votes, 3);
        assert_eq!(estimate.standing_votes, 1);
        assert_eq!(estimate.unavailable_pairs, 1);
        assert_eq!(estimate.median_dy, Some(0.65));
    }

    #[test]
    fn meaningful_shift_votes_for_position_opposite_calibration() {
        let measurements = [measurement(Some(true), Some(10.0))];

        let estimate = aggregate_measurements(DeskPosition::Standing, &measurements);

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
    }

    #[test]
    fn tied_pairwise_votes_are_uncertain() {
        let measurements = [
            measurement(Some(false), Some(0.0)),
            measurement(Some(true), Some(10.0)),
        ];

        let estimate = aggregate_measurements(DeskPosition::Sitting, &measurements);

        assert_eq!(estimate.position, None);
    }

    #[test]
    fn median_ignores_non_finite_values() {
        assert_eq!(median(&[f64::NAN, 3.0, 1.0]), Some(2.0));
        assert_eq!(median(&[f64::NAN]), None);
    }

    #[test]
    fn sitting_calibration_detects_standing_fixture() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let calibration = calibration(DeskPosition::Sitting, sitting);

        let estimate = estimate_position(&calibration, &[standing])?;

        assert_eq!(estimate.position, Some(DeskPosition::Standing));
        Ok(())
    }

    #[test]
    fn standing_calibration_detects_sitting_fixture() -> Result<(), Box<dyn Error>> {
        let sitting = load_fixture("sitting_bg_only.jpg")?;
        let standing = load_fixture("standing_bg_only.jpg")?;
        let calibration = calibration(DeskPosition::Standing, standing);

        let estimate = estimate_position(&calibration, &[sitting])?;

        assert_eq!(estimate.position, Some(DeskPosition::Sitting));
        Ok(())
    }

    fn load_fixture(name: &str) -> Result<opencv::core::Mat, Box<dyn Error>> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/public")
            .join(name);
        translation::load_grayscale(&path)
    }

    fn calibration(position: DeskPosition, frame: opencv::core::Mat) -> Calibration {
        Calibration {
            position,
            width: frame.cols(),
            height: frame.rows(),
            reference_frames: vec![frame],
            capture_elapsed: Duration::ZERO,
        }
    }

    fn measurement(has_vertical_shift: Option<bool>, dy: Option<f64>) -> PairMeasurement {
        PairMeasurement {
            has_vertical_shift,
            dy,
            confidence: 0.75,
        }
    }
}
