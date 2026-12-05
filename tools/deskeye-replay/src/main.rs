use std::{
    error::Error,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

use clap::Parser;
use deskeye::{
    detection::{DetectionSession, SessionObservation},
    domain::{DeskPosition, Transition},
};
use opencv::{
    core::Mat,
    prelude::{MatTraitConst, VideoCaptureTrait, VideoCaptureTraitConst},
    videoio,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Parser)]
#[command(about = "Replay a video through DeskEye's motion detection pipeline")]
struct Cli {
    /// Video to analyze. Use --scenario instead to evaluate labeled expectations.
    #[arg(long, value_name = "FILE", conflicts_with = "scenario")]
    video: Option<PathBuf>,

    /// TOML scenario containing a video and expected transitions.
    #[arg(long, value_name = "FILE", conflicts_with = "video")]
    scenario: Option<PathBuf>,

    /// Initial position (required with --video; stored in a scenario otherwise).
    #[arg(long, value_enum)]
    initial_position: Option<PositionArg>,

    /// Frames per second to sample for analysis.
    #[arg(long, default_value_t = 2)]
    processing_fps: u32,

    /// Override source video FPS metadata if it is missing or inaccurate.
    #[arg(long)]
    source_fps: Option<f64>,

    #[arg(long, default_value_t = 4)]
    minimum_motion_duration: u64,

    #[arg(long, default_value_t = 3)]
    stability_duration: u64,

    /// Directory for samples.csv and summary.json.
    #[arg(long, default_value = "deskeye-replay-report", value_name = "DIR")]
    output_dir: PathBuf,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum PositionArg {
    Sitting,
    Standing,
}

impl From<PositionArg> for DeskPosition {
    fn from(position: PositionArg) -> Self {
        match position {
            PositionArg::Sitting => Self::Sitting,
            PositionArg::Standing => Self::Standing,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Scenario {
    version: u32,
    video: PathBuf,
    initial_position: DeskPosition,
    expected_transition: Option<Vec<ExpectedTransition>>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpectedTransition {
    position: DeskPosition,
    earliest_seconds: f64,
    latest_seconds: f64,
}

#[derive(Clone, Debug, Serialize)]
struct DetectedTransition {
    seconds: f64,
    from: String,
    to: String,
}

#[derive(Clone, Debug, Serialize)]
struct Evaluation {
    passed: bool,
    failures: Vec<String>,
}

#[derive(Serialize)]
struct Summary {
    video: String,
    source_fps: f64,
    source_fps_basis: &'static str,
    processing_fps: u32,
    initial_position: String,
    minimum_motion_duration: u64,
    stability_duration: u64,
    decoded_frames: u64,
    sampled_frames: usize,
    transitions: Vec<DetectedTransition>,
    evaluation: Option<Evaluation>,
}

struct Sample {
    frame_index: u64,
    seconds: f64,
    observation: SessionObservation,
    position: DeskPosition,
}

struct ReplayOutput {
    source_fps: f64,
    decoded_frames: u64,
    samples: Vec<Sample>,
    transitions: Vec<DetectedTransition>,
}

fn main() -> ExitCode {
    match run() {
        Ok(passed) => {
            if passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        Err(error) => {
            eprintln!("deskeye-replay: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<bool, Box<dyn Error>> {
    let cli = Cli::parse();
    if !(1..=10).contains(&cli.processing_fps) {
        return invalid("processing-fps must be between 1 and 10");
    }
    if cli.minimum_motion_duration == 0 || cli.minimum_motion_duration > 60 {
        return invalid("minimum-motion-duration must be between 1 and 60 seconds");
    }
    if cli.stability_duration == 0 || cli.stability_duration > 30 {
        return invalid("stability-duration must be between 1 and 30 seconds");
    }

    validate_settings(
        cli.processing_fps,
        cli.minimum_motion_duration,
        cli.stability_duration,
        cli.source_fps,
    )?;

    let (video, initial_position, expectations) = if let Some(path) = cli.scenario.as_ref() {
        let scenario: Scenario = toml::from_str(&fs::read_to_string(path)?)?;
        if scenario.version != 1 {
            return invalid("unsupported scenario version; expected 1");
        }
        validate_expectations(scenario.expected_transition.as_deref().unwrap_or(&[]))?;
        let video_path = if scenario.video.is_absolute() {
            scenario.video.clone()
        } else {
            path.parent()
                .unwrap_or(Path::new("."))
                .join(&scenario.video)
        };
        (
            video_path,
            scenario.initial_position,
            scenario.expected_transition,
        )
    } else if let Some(video) = cli.video {
        let Some(position) = cli.initial_position else {
            return invalid("--initial-position is required with --video");
        };
        (video, position.into(), None)
    } else {
        return invalid("provide either --video or --scenario");
    };

    let source_fps_basis = if cli.source_fps.is_some() {
        "command-line override"
    } else {
        "video metadata"
    };

    let ReplayOutput {
        source_fps,
        decoded_frames,
        samples,
        transitions,
    } = replay(
        &video,
        initial_position,
        cli.processing_fps,
        cli.source_fps,
        cli.minimum_motion_duration,
        cli.stability_duration,
    )?;
    let evaluation = expectations
        .as_ref()
        .map(|expected| evaluate(expected, &transitions));
    write_reports(
        &cli.output_dir,
        &samples,
        &Summary {
            video: video.display().to_string(),
            source_fps,
            source_fps_basis,
            processing_fps: cli.processing_fps,
            initial_position: initial_position.as_str().to_owned(),
            minimum_motion_duration: cli.minimum_motion_duration,
            stability_duration: cli.stability_duration,
            decoded_frames,
            sampled_frames: samples.len(),
            transitions: transitions.clone(),
            evaluation: evaluation.clone(),
        },
    )?;

    println!(
        "Video: {} ({decoded_frames} frames, {source_fps:.3} FPS)",
        video.display()
    );
    for transition in &transitions {
        println!(
            "{:.3}s  {} → {}",
            transition.seconds, transition.from, transition.to
        );
    }
    match evaluation.as_ref() {
        Some(result) if result.passed => println!("PASS: all expected transitions matched"),
        Some(result) => {
            for failure in &result.failures {
                eprintln!("FAIL: {failure}");
            }
            eprintln!("FAIL: {} expectation mismatch(es)", result.failures.len());
        }
        None => println!("Evaluation: not evaluated (no expected transitions supplied)"),
    }
    println!("Reports: {}", cli.output_dir.display());
    Ok(evaluation.as_ref().is_none_or(|result| result.passed))
}

fn replay(
    path: &Path,
    initial_position: DeskPosition,
    processing_fps: u32,
    source_fps_override: Option<f64>,
    minimum_motion_duration: u64,
    stability_duration: u64,
) -> Result<ReplayOutput, Box<dyn Error>> {
    let mut capture = videoio::VideoCapture::from_file(&path.to_string_lossy(), videoio::CAP_ANY)?;
    if !capture.is_opened()? {
        return invalid(&format!("could not open video '{}'", path.display()));
    }
    let metadata_fps = capture.get(videoio::CAP_PROP_FPS)?;
    let source_fps = source_fps_override.unwrap_or(metadata_fps);
    if !source_fps.is_finite() || source_fps <= 0.0 {
        return invalid("video FPS metadata is missing/invalid; provide --source-fps");
    }

    let mut detector = DetectionSession::new(
        Duration::from_secs(minimum_motion_duration),
        Duration::from_secs(stability_duration),
    );
    let mut position = initial_position;
    let mut samples = Vec::new();
    let mut transitions = Vec::new();
    let mut frame = Mat::default();
    let mut frame_index = 0_u64;
    let mut next_sample_seconds = 0.0_f64;
    let sample_interval = 1.0 / f64::from(processing_fps);
    let epoch = Instant::now();
    loop {
        if !capture.read(&mut frame)? || frame.empty() {
            break;
        }
        let seconds = frame_index as f64 / source_fps;
        if seconds + 1e-9 >= next_sample_seconds {
            let observation =
                detector.process(&frame, epoch + Duration::from_secs_f64(seconds), position)?;
            if let Some(transition) = observation.transition {
                transitions.push(record_transition(seconds, transition));
                position = transition.to;
            }
            samples.push(Sample {
                frame_index,
                seconds,
                observation,
                position,
            });
            while next_sample_seconds <= seconds + 1e-9 {
                next_sample_seconds += sample_interval;
            }
        }
        frame_index += 1;
    }
    if frame_index == 0 {
        return invalid("video contains no decodable frames");
    }
    Ok(ReplayOutput {
        source_fps,
        decoded_frames: frame_index,
        samples,
        transitions,
    })
}

fn record_transition(seconds: f64, transition: Transition) -> DetectedTransition {
    DetectedTransition {
        seconds,
        from: transition.from.as_str().into(),
        to: transition.to.as_str().into(),
    }
}

fn evaluate(expected: &[ExpectedTransition], actual: &[DetectedTransition]) -> Evaluation {
    let mut failures = Vec::new();
    for (index, (expectation, detected)) in expected.iter().zip(actual).enumerate() {
        if expectation.position.as_str() != detected.to {
            failures.push(format!(
                "transition {} expected {}, got {} at {:.3}s",
                index + 1,
                expectation.position.as_str(),
                detected.to,
                detected.seconds
            ));
        }
        if detected.seconds < expectation.earliest_seconds
            || detected.seconds > expectation.latest_seconds
        {
            failures.push(format!(
                "transition {} at {:.3}s is outside [{:.3}, {:.3}]s",
                index + 1,
                detected.seconds,
                expectation.earliest_seconds,
                expectation.latest_seconds
            ));
        }
    }
    if actual.len() > expected.len() {
        failures.push(format!(
            "{} unexpected transition(s)",
            actual.len() - expected.len()
        ));
    } else if actual.len() < expected.len() {
        failures.push(format!(
            "{} expected transition(s) were missed",
            expected.len() - actual.len()
        ));
    }
    Evaluation {
        passed: failures.is_empty(),
        failures,
    }
}

fn validate_expectations(expectations: &[ExpectedTransition]) -> Result<(), Box<dyn Error>> {
    for (index, expectation) in expectations.iter().enumerate() {
        if !expectation.earliest_seconds.is_finite()
            || !expectation.latest_seconds.is_finite()
            || expectation.earliest_seconds < 0.0
            || expectation.latest_seconds < expectation.earliest_seconds
        {
            return invalid(&format!(
                "expected_transition {} has an invalid time window",
                index + 1
            ));
        }
    }
    Ok(())
}

fn validate_settings(
    fps: u32,
    motion: u64,
    stability: u64,
    source_fps: Option<f64>,
) -> Result<(), Box<dyn Error>> {
    if !(1..=10).contains(&fps) {
        return invalid("processing-fps must be between 1 and 10");
    }
    if motion == 0 || motion > 60 {
        return invalid("minimum-motion-duration must be between 1 and 60 seconds");
    }
    if stability == 0 || stability > 30 {
        return invalid("stability-duration must be between 1 and 30 seconds");
    }
    if source_fps.is_some_and(|fps| !fps.is_finite() || fps <= 0.0) {
        return invalid("source-fps must be a finite positive number");
    }
    Ok(())
}

fn write_reports(
    output: &Path,
    samples: &[Sample],
    summary: &Summary,
) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(output)?;
    let mut writer = csv::Writer::from_path(output.join("samples.csv"))?;
    writer.write_record([
        "frame_index",
        "seconds",
        "observation",
        "reason",
        "motion_source",
        "vertical_shift_px",
        "adjacent_duration_seconds",
        "phase_duration_seconds",
        "measurement_duration_seconds",
        "phase_accumulated_duration_seconds",
        "valid_tracks",
        "supporting_regions",
        "spatial_coverage",
        "position",
        "motion_elapsed_seconds",
        "stability_elapsed_seconds",
        "transition",
    ])?;
    for sample in samples {
        let evidence = sample.observation.evidence;
        let progress = sample.observation.progress;
        writer.write_record([
            sample.frame_index.to_string(),
            format!("{:.6}", sample.seconds),
            format!("{:?}", evidence.observation),
            format!("{:?}", evidence.reason),
            format!("{:?}", evidence.source),
            option_number(evidence.vertical_shift),
            option_duration(evidence.adjacent_duration),
            option_duration(evidence.phase_duration),
            option_duration(evidence.measurement_duration),
            option_duration(evidence.phase_accumulated_duration),
            evidence.valid_tracks.to_string(),
            evidence.supporting_regions.to_string(),
            format!("{:.4}", evidence.spatial_coverage),
            sample.position.as_str().to_owned(),
            format!("{:.3}", progress.motion_elapsed.as_secs_f64()),
            format!("{:.3}", progress.stability_elapsed.as_secs_f64()),
            sample
                .observation
                .transition
                .map(|transition| {
                    format!("{}->{}", transition.from.as_str(), transition.to.as_str())
                })
                .unwrap_or_default(),
        ])?;
    }
    writer.flush()?;
    fs::write(
        output.join("summary.json"),
        serde_json::to_string_pretty(summary)?,
    )?;
    Ok(())
}

fn option_number(value: Option<f64>) -> String {
    value
        .map(|number| format!("{number:.4}"))
        .unwrap_or_default()
}

fn option_duration(value: Option<Duration>) -> String {
    value
        .map(|duration| format!("{:.6}", duration.as_secs_f64()))
        .unwrap_or_default()
}

fn invalid<T>(message: &str) -> Result<T, Box<dyn Error>> {
    Err(io::Error::new(io::ErrorKind::InvalidInput, message.to_owned()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn expected(
        position: DeskPosition,
        earliest_seconds: f64,
        latest_seconds: f64,
    ) -> ExpectedTransition {
        ExpectedTransition {
            position,
            earliest_seconds,
            latest_seconds,
        }
    }

    fn detected(seconds: f64, to: &str) -> DetectedTransition {
        DetectedTransition {
            seconds,
            from: "sitting".into(),
            to: to.into(),
        }
    }

    #[test]
    fn expectation_matching_checks_target_and_time_window() {
        let result = evaluate(
            &[expected(DeskPosition::Standing, 4.0, 6.0)],
            &[detected(5.0, "standing")],
        );
        assert!(result.passed);
        assert!(
            !evaluate(
                &[expected(DeskPosition::Standing, 4.0, 6.0)],
                &[detected(7.0, "standing")]
            )
            .passed
        );
        assert!(
            !evaluate(
                &[expected(DeskPosition::Standing, 4.0, 6.0)],
                &[detected(5.0, "sitting")]
            )
            .passed
        );
    }

    #[test]
    fn empty_expected_list_catches_unexpected_transitions() {
        assert!(evaluate(&[], &[]).passed);
        assert!(!evaluate(&[], &[detected(1.0, "standing")]).passed);
    }

    #[test]
    fn scenario_stores_expectations_but_not_replay_settings() {
        let scenario: Scenario = toml::from_str(
            "version = 1\nvideo = 'desk.mp4'\ninitial_position = 'sitting'\nexpected_transition = []",
        )
        .unwrap();
        assert!(scenario.expected_transition.unwrap().is_empty());

        let legacy_settings = "version = 1\nvideo = 'desk.mp4'\ninitial_position = 'sitting'\n\n[detection]\nminimum_motion_duration = 5";
        assert!(toml::from_str::<Scenario>(legacy_settings).is_err());
    }

    #[test]
    fn sampling_schedule_uses_source_time() {
        let sample_interval = 0.5;
        let mut next = 0.0;
        let mut selected = Vec::new();
        for frame in 0..=60 {
            let seconds = frame as f64 / 30.0;
            if seconds + 1e-9 >= next {
                selected.push(frame);
                while next <= seconds + 1e-9 {
                    next += sample_interval;
                }
            }
        }
        assert_eq!(selected, [0, 15, 30, 45, 60]);
    }
}
