//! Worker-thread orchestration for calibration and periodic desk monitoring.

use std::{
    collections::VecDeque,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime},
};

use crate::{
    activity::{ActivitySource, X11ActivitySource},
    camera,
    monitor::{
        CalibrationInfo, DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT,
        DEFAULT_MINIMUM_REFERENCE_AGREEMENT_PERCENT, DEFAULT_MINIMUM_REFERENCE_CONFIDENCE_PERCENT,
        DeskPosition, Monitor, MonitorState, PositionEstimate,
    },
};
use deskeye_engine::AnalysisConfig;
use deskeye_engine::SparseMotionTracker;
use opencv::prelude::MatTraitConst;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MonitoringMode {
    /// Take a short sample at the configured interval; the camera is otherwise off.
    #[default]
    Periodic,
    /// Keep the camera open and use sparse optical flow to observe transitions.
    Hybrid,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeConfig {
    pub device_index: i32,
    pub monitoring_mode: MonitoringMode,
    pub tracking_fps: u32,
    pub settle_duration: Duration,
    pub sample_interval: Duration,
    pub activity_poll_interval: Duration,
    pub inactivity_timeout: Duration,
    pub capture_duration: Duration,
    pub sample_count: usize,
    pub minimum_position_confidence_percent: f64,
    pub minimum_reference_confidence_percent: f64,
    pub minimum_reference_agreement_percent: f64,
    pub analysis: AnalysisConfig,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            device_index: 0,
            monitoring_mode: MonitoringMode::default(),
            tracking_fps: 2,
            settle_duration: Duration::from_secs(3),
            sample_interval: Duration::from_secs(120),
            activity_poll_interval: Duration::from_secs(1),
            inactivity_timeout: Duration::from_secs(300),
            capture_duration: Duration::from_secs(2),
            sample_count: 10,
            minimum_position_confidence_percent: DEFAULT_MINIMUM_POSITION_CONFIDENCE_PERCENT,
            minimum_reference_confidence_percent: DEFAULT_MINIMUM_REFERENCE_CONFIDENCE_PERCENT,
            minimum_reference_agreement_percent: DEFAULT_MINIMUM_REFERENCE_AGREEMENT_PERCENT,
            analysis: AnalysisConfig::default(),
        }
    }
}

impl RuntimeConfig {
    pub fn validate(&self) -> io::Result<()> {
        if self.device_index < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "camera device index must be zero or greater",
            ));
        }
        if !(1..=10).contains(&self.tracking_fps) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "tracking FPS must be between 1 and 10",
            ));
        }
        if self.settle_duration < Duration::from_secs(1)
            || self.settle_duration > Duration::from_secs(30)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "settling duration must be between 1 and 30 seconds",
            ));
        }
        for (name, duration) in [
            ("sample interval", self.sample_interval),
            ("activity poll interval", self.activity_poll_interval),
            ("inactivity timeout", self.inactivity_timeout),
            ("camera capture duration", self.capture_duration),
        ] {
            if duration.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{name} must be greater than zero"),
                ));
            }
        }
        if self.sample_count == 0 || self.sample_count > u32::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "camera sample count must be between 1 and u32::MAX",
            ));
        }
        if !self.minimum_position_confidence_percent.is_finite()
            || !(0.0..=100.0).contains(&self.minimum_position_confidence_percent)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "minimum position confidence must be between 0 and 100 percent",
            ));
        }
        for (name, value) in [
            (
                "minimum reference confidence",
                self.minimum_reference_confidence_percent,
            ),
            (
                "minimum reference agreement",
                self.minimum_reference_agreement_percent,
            ),
        ] {
            if !value.is_finite() || !(0.0..=100.0).contains(&value) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{name} must be between 0 and 100 percent"),
                ));
            }
        }
        self.analysis.validate()?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SamplingKind {
    Calibration,
    Manual,
    Scheduled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Operation {
    Calibration,
    Sampling,
}

#[derive(Debug)]
pub enum RuntimeCommand {
    Calibrate(DeskPosition),
    SampleNow,
    ForceCurrentPosition,
    PauseMonitoring,
    ResumeMonitoring,
    UpdateConfig(Box<RuntimeConfig>),
    Stop,
}

#[derive(Clone, Debug)]
pub enum RuntimeEvent {
    CalibrationRequired,
    SamplingStarted {
        kind: SamplingKind,
    },
    CalibrationCompleted {
        info: CalibrationInfo,
        state: MonitorState,
    },
    EstimateUpdated {
        estimate: PositionEstimate,
        state: MonitorState,
    },
    PositionForced {
        position: DeskPosition,
        state: MonitorState,
    },
    MotionStatus {
        status: String,
    },
    OperationFailed {
        operation: Operation,
        message: String,
        state: MonitorState,
    },
    CaptureFailed {
        operation: Operation,
        state: MonitorState,
    },
    ActivityChanged {
        active: bool,
    },
    ActivityUnavailable {
        message: String,
    },
    ConfigurationApplied {
        camera_changed: bool,
    },
    ConfigurationRejected {
        message: String,
    },
    Stopped,
}

/// Owns the runtime worker and its command/event channels.
///
/// Dropping or stopping the handle requests shutdown. A camera backend blocked
/// inside a frame read may delay worker termination until that read returns.
pub struct MonitorRuntime {
    commands: Sender<RuntimeCommand>,
    events: Receiver<RuntimeEvent>,
    stop_requested: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MonitorRuntime {
    /// Start monitoring with the default settings.
    pub fn start(device_index: i32) -> io::Result<Self> {
        let config = RuntimeConfig {
            device_index,
            ..RuntimeConfig::default()
        };
        Self::start_with_config(config)
    }

    pub fn start_with_config(config: RuntimeConfig) -> io::Result<Self> {
        config.validate()?;

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::Builder::new()
            .name("deskeye-monitor".to_owned())
            .spawn(move || run_worker(config, command_rx, event_tx, worker_stop))?;

        Ok(Self {
            commands: command_tx,
            events: event_rx,
            stop_requested,
            worker: Some(worker),
        })
    }

    pub fn send(&self, command: RuntimeCommand) -> Result<(), mpsc::SendError<RuntimeCommand>> {
        if matches!(command, RuntimeCommand::Stop) {
            self.stop_requested.store(true, Ordering::Release);
        }
        self.commands.send(command)
    }

    pub fn recv(&self) -> Result<RuntimeEvent, mpsc::RecvError> {
        self.events.recv()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<RuntimeEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<RuntimeEvent, TryRecvError> {
        self.events.try_recv()
    }

    pub fn stop(&mut self) {
        self.stop_requested.store(true, Ordering::Release);
        let _ = self.commands.send(RuntimeCommand::Stop);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for MonitorRuntime {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
struct PendingCommands {
    calibration: Option<DeskPosition>,
    sample_now: bool,
    force_position: bool,
    monitoring_paused: Option<bool>,
    stop: bool,
    configuration: Option<RuntimeConfig>,
}

fn run_worker(
    mut config: RuntimeConfig,
    commands: Receiver<RuntimeCommand>,
    events: Sender<RuntimeEvent>,
    stop_requested: Arc<AtomicBool>,
) {
    let mut monitor =
        Monitor::with_config(config.minimum_position_confidence_percent, config.analysis);
    monitor.set_reference_thresholds(
        config.minimum_reference_confidence_percent,
        config.minimum_reference_agreement_percent,
    );
    let mut next_sample_at = None;
    let mut monitoring_paused = false;
    let mut pending = PendingCommands::default();
    let mut activity_source: Option<Box<dyn ActivitySource>> = None;
    let mut user_active = true;
    let mut next_activity_poll = Instant::now();
    let mut camera_stream: Option<camera::CameraStream> = None;
    let mut motion_tracker = SparseMotionTracker::default();
    let mut next_tracking_at = Instant::now();
    let mut consecutive_motion = 0_u8;
    let mut transition_started_at: Option<Instant> = None;
    let mut settling_started_at: Option<Instant> = None;
    let mut endpoint_frames = VecDeque::with_capacity(5);

    if events.send(RuntimeEvent::CalibrationRequired).is_err() {
        return;
    }
    match X11ActivitySource::connect() {
        Ok(source) => activity_source = Some(Box::new(source)),
        Err(error) => {
            let _ = events.send(RuntimeEvent::ActivityUnavailable {
                message: error.to_string(),
            });
        }
    }

    loop {
        collect_pending(&commands, &mut pending, &stop_requested);
        if pending.stop || stop_requested.load(Ordering::Acquire) {
            break;
        }

        if let Some(paused) = pending.monitoring_paused.take() {
            monitoring_paused = paused;
            if paused {
                pending.sample_now = false;
                next_sample_at = None;
                camera_stream = None;
                motion_tracker.reset();
                transition_started_at = None;
                settling_started_at = None;
                endpoint_frames.clear();
            } else if monitor.calibration_info().is_some() {
                // Start with a full interval after resuming instead of trying to
                // catch up on samples skipped while monitoring was paused.
                next_sample_at = Some(Instant::now() + config.sample_interval);
            }
        }

        if let Some(updated) = pending.configuration.take() {
            if let Err(error) = updated.validate() {
                if !send_event(
                    &events,
                    RuntimeEvent::ConfigurationRejected {
                        message: error.to_string(),
                    },
                ) {
                    break;
                }
                continue;
            }
            let camera_changed = config.device_index != updated.device_index;
            camera_stream = None;
            motion_tracker.reset();
            transition_started_at = None;
            settling_started_at = None;
            endpoint_frames.clear();
            let had_calibration = monitor.calibration_info().is_some();
            monitor.set_minimum_position_confidence(updated.minimum_position_confidence_percent);
            monitor.set_reference_thresholds(
                updated.minimum_reference_confidence_percent,
                updated.minimum_reference_agreement_percent,
            );
            monitor.set_analysis_config(updated.analysis);
            config = updated;
            next_activity_poll = Instant::now();
            if camera_changed {
                monitor.clear_calibration();
                next_sample_at = None;
            } else if !monitoring_paused && monitor.calibration_info().is_some() {
                next_sample_at = Some(Instant::now() + config.sample_interval);
            }
            if !send_event(
                &events,
                RuntimeEvent::ConfigurationApplied { camera_changed },
            ) {
                break;
            }
            if camera_changed
                && had_calibration
                && !send_event(&events, RuntimeEvent::CalibrationRequired)
            {
                break;
            }
            continue;
        }

        if pending.force_position {
            pending.force_position = false;
            if let Some(position) = monitor.force_opposite_position()
                && !send_event(
                    &events,
                    RuntimeEvent::PositionForced {
                        position,
                        state: monitor.state().clone(),
                    },
                )
            {
                break;
            }
            motion_tracker.reset();
            transition_started_at = None;
            settling_started_at = None;
            endpoint_frames.clear();
            continue;
        }

        if !monitoring_paused && let Some(position) = pending.calibration.take() {
            pending.sample_now = false;
            if !calibrate(
                position,
                &config,
                &mut monitor,
                &events,
                &stop_requested,
                &mut next_sample_at,
                &mut camera_stream,
            ) {
                break;
            }
            motion_tracker.reset();
            endpoint_frames.clear();
            transition_started_at = None;
            settling_started_at = None;
            continue;
        }

        if pending.sample_now && !monitoring_paused {
            pending.sample_now = false;
            if !sample(
                SamplingKind::Manual,
                &config,
                &mut monitor,
                &events,
                &stop_requested,
                &mut next_sample_at,
                &mut camera_stream,
            ) {
                break;
            }
            motion_tracker.reset();
            endpoint_frames.clear();
            continue;
        }

        if Instant::now() >= next_activity_poll {
            if let Some(source) = activity_source.as_mut() {
                match source.idle_duration() {
                    Ok(idle) => {
                        let active = is_user_active(idle, config.inactivity_timeout);
                        if active != user_active {
                            user_active = active;
                            monitor.set_position_timer_active(active);
                            if !send_event(&events, RuntimeEvent::ActivityChanged { active }) {
                                break;
                            }
                        }
                    }
                    Err(error) => {
                        let _ = events.send(RuntimeEvent::ActivityUnavailable {
                            message: error.to_string(),
                        });
                        activity_source = None;
                    }
                }
            }
            next_activity_poll = Instant::now() + config.activity_poll_interval;
        }

        let sample_timeout = next_sample_at
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(60));
        let mut timeout =
            sample_timeout.min(next_activity_poll.saturating_duration_since(Instant::now()));
        if !monitoring_paused
            && config.monitoring_mode == MonitoringMode::Hybrid
            && monitor.calibration_info().is_some()
            && camera_stream.is_none()
            && Instant::now() >= next_tracking_at
        {
            let preferred_width = monitor
                .calibration_info()
                .map(|info| info.width)
                .unwrap_or(640);
            match camera::CameraStream::open(config.device_index, preferred_width) {
                Ok(stream) => {
                    tracing::info!(
                        width = stream.dimensions().0,
                        height = stream.dimensions().1,
                        "opened persistent hybrid camera stream"
                    );
                    camera_stream = Some(stream);
                    motion_tracker.reset();
                    next_tracking_at = Instant::now();
                }
                Err(error) => {
                    monitor.record_capture_failure(&*error);
                    if !send_event(
                        &events,
                        RuntimeEvent::CaptureFailed {
                            operation: Operation::Sampling,
                            state: monitor.state().clone(),
                        },
                    ) {
                        break;
                    }
                    next_tracking_at = Instant::now() + Duration::from_secs(5);
                }
            }
        }
        if !monitoring_paused
            && config.monitoring_mode == MonitoringMode::Hybrid
            && monitor.calibration_info().is_some()
        {
            timeout = timeout.min(next_tracking_at.saturating_duration_since(Instant::now()));
        }
        match commands.recv_timeout(timeout) {
            Ok(command) => accept_command(command, &mut pending, &stop_requested),
            Err(RecvTimeoutError::Timeout) => {
                if !monitoring_paused
                    && next_sample_at.is_some_and(|deadline| Instant::now() >= deadline)
                {
                    let continued = sample(
                        SamplingKind::Scheduled,
                        &config,
                        &mut monitor,
                        &events,
                        &stop_requested,
                        &mut next_sample_at,
                        &mut camera_stream,
                    );
                    motion_tracker.reset();
                    endpoint_frames.clear();
                    if !continued {
                        break;
                    }
                }
                if config.monitoring_mode == MonitoringMode::Hybrid
                    && camera_stream.is_some()
                    && Instant::now() >= next_tracking_at
                    && !hybrid_tracking_tick(
                        &config,
                        &mut monitor,
                        &events,
                        &mut camera_stream,
                        &mut motion_tracker,
                        &mut consecutive_motion,
                        &mut transition_started_at,
                        &mut settling_started_at,
                        &mut endpoint_frames,
                    )
                {
                    break;
                }
                next_tracking_at =
                    Instant::now() + Duration::from_secs_f64(1.0 / f64::from(config.tracking_fps));
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let _ = events.send(RuntimeEvent::Stopped);
}

fn accept_command(
    command: RuntimeCommand,
    pending: &mut PendingCommands,
    stop_requested: &AtomicBool,
) {
    match command {
        RuntimeCommand::Calibrate(position) => pending.calibration = Some(position),
        RuntimeCommand::SampleNow => {
            if pending.monitoring_paused != Some(true) {
                pending.sample_now = true;
            }
        }
        RuntimeCommand::ForceCurrentPosition => pending.force_position = true,
        RuntimeCommand::PauseMonitoring => {
            pending.monitoring_paused = Some(true);
            pending.sample_now = false;
        }
        RuntimeCommand::ResumeMonitoring => pending.monitoring_paused = Some(false),
        RuntimeCommand::Stop => {
            stop_requested.store(true, Ordering::Release);
            pending.stop = true;
        }
        RuntimeCommand::UpdateConfig(config) => pending.configuration = Some(*config),
    }
}

fn collect_pending(
    commands: &Receiver<RuntimeCommand>,
    pending: &mut PendingCommands,
    stop_requested: &AtomicBool,
) {
    loop {
        match commands.try_recv() {
            Ok(command) => accept_command(command, pending, stop_requested),
            Err(TryRecvError::Empty | TryRecvError::Disconnected) => return,
        }
    }
}

fn calibrate(
    position: DeskPosition,
    config: &RuntimeConfig,
    monitor: &mut Monitor,
    events: &Sender<RuntimeEvent>,
    stop_requested: &AtomicBool,
    next_sample_at: &mut Option<Instant>,
    camera_stream: &mut Option<camera::CameraStream>,
) -> bool {
    if !send_event(
        events,
        RuntimeEvent::SamplingStarted {
            kind: SamplingKind::Calibration,
        },
    ) {
        return false;
    }

    let preferred_width = monitor
        .calibration_info()
        .map(|info| info.width)
        .unwrap_or(640);
    let capture = capture_batch(config, camera_stream, stop_requested, preferred_width);
    if stop_requested.load(Ordering::Acquire) {
        return false;
    }

    let capture = match capture {
        Ok(capture) => {
            monitor.record_capture_success(SystemTime::now());
            capture
        }
        Err(error) => {
            monitor.record_capture_failure(&*error);
            let needs_calibration = monitor.calibration_info().is_none();
            if needs_calibration {
                *next_sample_at = None;
            }
            let sent = send_event(
                events,
                RuntimeEvent::CaptureFailed {
                    operation: Operation::Calibration,
                    state: monitor.state().clone(),
                },
            );
            return sent
                && (!needs_calibration || send_event(events, RuntimeEvent::CalibrationRequired));
        }
    };

    match monitor.calibrate(position, capture.frames, capture.elapsed) {
        Ok(info) => {
            let completed_at = Instant::now();
            *next_sample_at = Some(deadline_after_calibration(
                completed_at,
                config.sample_interval,
            ));
            let state = monitor.state().clone();
            send_event(events, RuntimeEvent::CalibrationCompleted { info, state })
        }
        Err(error) => {
            monitor.record_sampling_failure(&*error);
            if monitor.calibration_info().is_none() {
                *next_sample_at = None;
            }
            send_event(
                events,
                RuntimeEvent::OperationFailed {
                    operation: Operation::Calibration,
                    message: error.to_string(),
                    state: monitor.state().clone(),
                },
            ) && send_event(events, RuntimeEvent::CalibrationRequired)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sample(
    kind: SamplingKind,
    config: &RuntimeConfig,
    monitor: &mut Monitor,
    events: &Sender<RuntimeEvent>,
    stop_requested: &AtomicBool,
    next_sample_at: &mut Option<Instant>,
    camera_stream: &mut Option<camera::CameraStream>,
) -> bool {
    if monitor.calibration_info().is_none() {
        *next_sample_at = None;
        return send_event(
            events,
            RuntimeEvent::OperationFailed {
                operation: Operation::Sampling,
                message: "desk position must be calibrated before sampling".to_owned(),
                state: monitor.state().clone(),
            },
        );
    }

    if !send_event(events, RuntimeEvent::SamplingStarted { kind }) {
        return false;
    }
    let capture_started_at = Instant::now();
    let preferred_width = monitor
        .calibration_info()
        .map(|info| info.width)
        .unwrap_or(640);
    let capture = capture_batch(config, camera_stream, stop_requested, preferred_width);
    if stop_requested.load(Ordering::Acquire) {
        return false;
    }

    let result = match capture {
        Ok(capture) => {
            monitor.record_capture_success(SystemTime::now());
            let analysis = monitor.sample(&capture.frames);
            analysis.map(|estimate| {
                let state = monitor.state().clone();
                (estimate, state)
            })
        }
        Err(error) => {
            monitor.record_capture_failure(&*error);
            Err(error)
        }
    };

    // Advance from the actual capture start and skip whole intervals if the operation
    // took long enough to miss a deadline. This prevents immediate catch-up captures.
    let completed_at = Instant::now();
    *next_sample_at = Some(deadline_after_sample(
        capture_started_at,
        completed_at,
        config.sample_interval,
    ));

    match result {
        Ok((estimate, state)) => {
            // Uncertain observations update diagnostics only; the confirmed pose
            // is retained and the sampling deadline remains enabled.
            send_event(events, RuntimeEvent::EstimateUpdated { estimate, state })
        }
        Err(error) => {
            if monitor.state().last_capture_error.is_some() {
                send_event(
                    events,
                    RuntimeEvent::CaptureFailed {
                        operation: Operation::Sampling,
                        state: monitor.state().clone(),
                    },
                )
            } else {
                monitor.record_sampling_failure(&*error);
                send_event(
                    events,
                    RuntimeEvent::OperationFailed {
                        operation: Operation::Sampling,
                        message: error.to_string(),
                        state: monitor.state().clone(),
                    },
                )
            }
        }
    }
}

fn capture_batch(
    config: &RuntimeConfig,
    stream: &mut Option<camera::CameraStream>,
    stop_requested: &AtomicBool,
    preferred_width: i32,
) -> Result<camera::CaptureBatch, Box<dyn std::error::Error>> {
    if config.monitoring_mode == MonitoringMode::Hybrid {
        if stream.is_none() {
            *stream = Some(camera::CameraStream::open(
                config.device_index,
                preferred_width,
            )?);
        }
        return stream.as_mut().expect("stream was opened").capture_batch(
            config.capture_duration,
            config.sample_count,
            || stop_requested.load(Ordering::Acquire),
        );
    }
    camera::capture_batch(
        config.device_index,
        config.capture_duration,
        config.sample_count,
        || stop_requested.load(Ordering::Acquire),
    )
}

#[allow(clippy::too_many_arguments)]
fn hybrid_tracking_tick(
    config: &RuntimeConfig,
    monitor: &mut Monitor,
    events: &Sender<RuntimeEvent>,
    stream: &mut Option<camera::CameraStream>,
    tracker: &mut SparseMotionTracker,
    consecutive_motion: &mut u8,
    transition_started_at: &mut Option<Instant>,
    settling_started_at: &mut Option<Instant>,
    endpoint_frames: &mut VecDeque<opencv::core::Mat>,
) -> bool {
    if stream.is_none() {
        return true;
    }
    let frame_result = stream.as_mut().expect("stream checked above").read();
    let frame = match frame_result {
        Ok(frame) => frame,
        Err(error) => {
            monitor.record_capture_failure(&*error);
            let preferred_width = monitor
                .calibration_info()
                .map(|info| info.width)
                .unwrap_or(640);
            *stream = camera::CameraStream::open(config.device_index, preferred_width).ok();
            tracker.reset();
            endpoint_frames.clear();
            *transition_started_at = None;
            *settling_started_at = None;
            return send_event(
                events,
                RuntimeEvent::CaptureFailed {
                    operation: Operation::Sampling,
                    state: monitor.state().clone(),
                },
            );
        }
    };
    monitor.record_capture_success(SystemTime::now());
    let motion = match tracker.update(&frame) {
        Ok(motion) => motion,
        Err(error) => {
            monitor.record_sampling_failure(&error);
            tracker.reset();
            return true;
        }
    };
    endpoint_frames.push_back(frame);
    while endpoint_frames.len() > 5 {
        endpoint_frames.pop_front();
    }

    match motion.moving {
        Some(true) => {
            *consecutive_motion = consecutive_motion.saturating_add(1);
            *settling_started_at = None;
            if *consecutive_motion >= 2 {
                transition_started_at.get_or_insert_with(Instant::now);
            }
        }
        Some(false) => {
            *consecutive_motion = 0;
            if transition_started_at.is_some() {
                settling_started_at.get_or_insert_with(Instant::now);
            }
        }
        None => {
            if transition_started_at.is_some() {
                *settling_started_at = None;
            }
        }
    }

    let status = if transition_started_at.is_some() {
        if settling_started_at.is_some() {
            "Desk motion paused · confirming a stable endpoint".to_owned()
        } else {
            format!(
                "Desk moving · {} tracks across {} regions",
                motion.valid_tracks, motion.supporting_regions
            )
        }
    } else if motion.moving.is_some() {
        format!(
            "Hybrid tracking · {} tracks across {} regions",
            motion.valid_tracks, motion.supporting_regions
        )
    } else {
        "Hybrid tracking · insufficient visual evidence".to_owned()
    };
    if !send_event(events, RuntimeEvent::MotionStatus { status }) {
        return false;
    }

    let settled =
        settling_started_at.is_some_and(|start| start.elapsed() >= config.settle_duration);
    if transition_started_at.is_some_and(|start| start.elapsed() >= Duration::from_secs(90)) {
        if !send_event(
            events,
            RuntimeEvent::MotionStatus {
                status: "Motion observation timed out · position remains unconfirmed".to_owned(),
            },
        ) {
            return false;
        }
        *transition_started_at = None;
        *settling_started_at = None;
        *consecutive_motion = 0;
        tracker.reset();
        endpoint_frames.clear();
        return true;
    }
    if !settled {
        return true;
    }

    let observations = endpoint_frames
        .iter()
        .filter_map(|frame| frame.try_clone().ok())
        .collect::<Vec<_>>();
    let estimate = match monitor.sample(&observations) {
        Ok(estimate) => estimate,
        Err(error) => {
            monitor.record_sampling_failure(&*error);
            *transition_started_at = None;
            *settling_started_at = None;
            endpoint_frames.clear();
            return true;
        }
    };

    if !send_event(
        events,
        RuntimeEvent::EstimateUpdated {
            estimate,
            state: monitor.state().clone(),
        },
    ) {
        return false;
    }

    if monitor.state().last_known_position
        == monitor
            .state()
            .latest_estimate
            .as_ref()
            .and_then(|e| e.position)
        && monitor.state().pending_position_confirmation.is_none()
    {
        // Stable and known endpoint: resume tracking without keeping stale motion
        // vectors from the transition in the optical-flow baseline.
        tracker.reset();
    }
    *transition_started_at = None;
    *settling_started_at = None;
    *consecutive_motion = 0;
    endpoint_frames.clear();
    true
}

fn send_event(events: &Sender<RuntimeEvent>, event: RuntimeEvent) -> bool {
    events.send(event).is_ok()
}

fn deadline_after_sample(
    started_at: Instant,
    completed_at: Instant,
    interval: Duration,
) -> Instant {
    let mut deadline = started_at + interval;
    while deadline <= completed_at {
        deadline += interval;
    }
    deadline
}

fn deadline_after_calibration(completed_at: Instant, interval: Duration) -> Instant {
    completed_at + interval
}

fn is_user_active(idle: Duration, inactivity_timeout: Duration) -> bool {
    idle < inactivity_timeout
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{
        MonitorRuntime, PendingCommands, RuntimeCommand, accept_command,
        deadline_after_calibration, deadline_after_sample, is_user_active,
    };
    use crate::monitor::DeskPosition;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn schedule_is_interval_after_calibration_completion() {
        let completed = Instant::now();
        let interval = Duration::from_secs(120);

        assert_eq!(
            deadline_after_calibration(completed, interval),
            completed + interval
        );
    }

    #[test]
    fn schedule_skips_missed_intervals_without_catch_up() {
        let started = Instant::now();
        let interval = Duration::from_secs(120);
        let completed = started + Duration::from_secs(250);

        assert_eq!(
            deadline_after_sample(started, completed, interval),
            started + Duration::from_secs(360)
        );
    }

    #[test]
    fn schedule_uses_a_full_interval_after_normal_sample_start() {
        let started = Instant::now();
        let interval = Duration::from_secs(120);
        let completed = started + Duration::from_secs(2);

        assert_eq!(
            deadline_after_sample(started, completed, interval),
            started + interval
        );
    }

    #[test]
    fn manual_sample_resets_deadline_from_its_capture_start() {
        let previous_sample_started = Instant::now();
        let interval = Duration::from_secs(120);
        let previous_deadline = previous_sample_started + interval;
        let manual_started = previous_sample_started + Duration::from_secs(45);
        let manual_completed = manual_started + Duration::from_secs(2);

        let next_deadline = deadline_after_sample(manual_started, manual_completed, interval);

        assert_eq!(next_deadline, manual_started + interval);
        assert_ne!(next_deadline, previous_deadline);
    }

    #[test]
    fn repeated_manual_commands_coalesce_to_one_pending_sample() {
        let mut pending = PendingCommands::default();
        let stop_requested = AtomicBool::new(false);
        for _ in 0..10 {
            accept_command(RuntimeCommand::SampleNow, &mut pending, &stop_requested);
        }

        assert!(pending.sample_now);
    }

    #[test]
    fn pausing_clears_pending_manual_samples_and_ignores_new_sample_requests() {
        let mut pending = PendingCommands::default();
        let stop_requested = AtomicBool::new(false);
        accept_command(RuntimeCommand::SampleNow, &mut pending, &stop_requested);
        accept_command(
            RuntimeCommand::PauseMonitoring,
            &mut pending,
            &stop_requested,
        );
        accept_command(RuntimeCommand::SampleNow, &mut pending, &stop_requested);

        assert_eq!(pending.monitoring_paused, Some(true));
        assert!(!pending.sample_now);
    }

    #[test]
    fn resume_replaces_pending_pause() {
        let mut pending = PendingCommands::default();
        let stop_requested = AtomicBool::new(false);
        accept_command(
            RuntimeCommand::PauseMonitoring,
            &mut pending,
            &stop_requested,
        );
        accept_command(
            RuntimeCommand::ResumeMonitoring,
            &mut pending,
            &stop_requested,
        );

        assert_eq!(pending.monitoring_paused, Some(false));
    }

    #[test]
    fn repeated_force_position_commands_coalesce() {
        let mut pending = PendingCommands::default();
        let stop_requested = AtomicBool::new(false);
        for _ in 0..10 {
            accept_command(
                RuntimeCommand::ForceCurrentPosition,
                &mut pending,
                &stop_requested,
            );
        }

        assert!(pending.force_position);
    }

    #[test]
    fn latest_pending_calibration_replaces_earlier_request() {
        let mut pending = PendingCommands::default();
        let stop_requested = AtomicBool::new(false);
        accept_command(
            RuntimeCommand::Calibrate(DeskPosition::Sitting),
            &mut pending,
            &stop_requested,
        );
        accept_command(
            RuntimeCommand::Calibrate(DeskPosition::Standing),
            &mut pending,
            &stop_requested,
        );

        assert_eq!(pending.calibration, Some(DeskPosition::Standing));
    }

    #[test]
    fn stop_command_sets_shutdown_flag() {
        let mut pending = PendingCommands::default();
        let stop_requested = AtomicBool::new(false);

        accept_command(RuntimeCommand::Stop, &mut pending, &stop_requested);

        assert!(pending.stop);
        assert!(stop_requested.load(std::sync::atomic::Ordering::Acquire));
    }

    #[test]
    fn runtime_config_rejects_zero_intervals() {
        let config = super::RuntimeConfig {
            sample_interval: Duration::ZERO,
            ..super::RuntimeConfig::default()
        };
        assert!(config.validate().is_err());
        assert!(super::RuntimeConfig::default().validate().is_ok());
    }

    #[test]
    fn user_becomes_inactive_at_five_minutes_without_input() {
        let timeout = Duration::from_secs(300);
        assert!(is_user_active(Duration::from_secs(299), timeout));
        assert!(!is_user_active(Duration::from_secs(300), timeout));
        assert!(!is_user_active(Duration::from_secs(301), timeout));
    }

    #[test]
    fn runtime_rejects_invalid_camera_device_index() {
        assert_eq!(
            MonitorRuntime::start(-1).err().unwrap().kind(),
            std::io::ErrorKind::InvalidInput
        );
    }

    #[test]
    fn live_configuration_update_is_acknowledged_by_the_worker() {
        let mut runtime = MonitorRuntime::start(0).unwrap();
        let _ = runtime.recv_timeout(Duration::from_secs(1)).unwrap();
        let updated = super::RuntimeConfig {
            sample_interval: Duration::from_secs(90),
            ..super::RuntimeConfig::default()
        };
        runtime
            .send(RuntimeCommand::UpdateConfig(Box::new(updated)))
            .unwrap();

        loop {
            if matches!(
                runtime.recv_timeout(Duration::from_secs(1)).unwrap(),
                super::RuntimeEvent::ConfigurationApplied {
                    camera_changed: false
                }
            ) {
                break;
            }
        }
        runtime.stop();
    }
}
