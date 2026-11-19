//! Worker-thread orchestration for calibration and periodic desk monitoring.

use std::{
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
    monitor::{CalibrationInfo, DeskPosition, Monitor, MonitorState, PositionEstimate},
};

const DEFAULT_SAMPLE_INTERVAL: Duration = Duration::from_secs(120);
const ACTIVITY_POLL_INTERVAL: Duration = Duration::from_secs(1);
const INACTIVITY_TIMEOUT: Duration = Duration::from_secs(5 * 60);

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
    PositionConfirmationRequired {
        estimate: PositionEstimate,
        state: MonitorState,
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
    /// Start monitoring with the standard two-minute sample interval.
    pub fn start(device_index: i32) -> io::Result<Self> {
        Self::start_with_interval(device_index, DEFAULT_SAMPLE_INTERVAL)
    }

    fn start_with_interval(device_index: i32, interval: Duration) -> io::Result<Self> {
        validate_interval(interval)?;

        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = mpsc::channel();
        let stop_requested = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_requested);
        let worker = thread::Builder::new()
            .name("deskeye-monitor".to_owned())
            .spawn(move || run_worker(device_index, interval, command_rx, event_tx, worker_stop))?;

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
    stop: bool,
}

fn run_worker(
    device_index: i32,
    interval: Duration,
    commands: Receiver<RuntimeCommand>,
    events: Sender<RuntimeEvent>,
    stop_requested: Arc<AtomicBool>,
) {
    let mut monitor = Monitor::new();
    let mut next_sample_at = None;
    let mut pending = PendingCommands::default();
    let mut activity_source: Option<Box<dyn ActivitySource>> = None;
    let mut user_active = true;
    let mut next_activity_poll = Instant::now();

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
            continue;
        }

        if let Some(position) = pending.calibration.take() {
            pending.sample_now = false;
            if !calibrate(
                position,
                device_index,
                interval,
                &mut monitor,
                &events,
                &stop_requested,
                &mut next_sample_at,
            ) {
                break;
            }
            continue;
        }

        if pending.sample_now {
            pending.sample_now = false;
            if !sample(
                SamplingKind::Manual,
                device_index,
                interval,
                &mut monitor,
                &events,
                &stop_requested,
                &mut next_sample_at,
            ) {
                break;
            }
            continue;
        }

        if Instant::now() >= next_activity_poll {
            if let Some(source) = activity_source.as_mut() {
                match source.idle_duration() {
                    Ok(idle) => {
                        let active = is_user_active(idle);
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
            next_activity_poll = Instant::now() + ACTIVITY_POLL_INTERVAL;
        }

        let sample_timeout = next_sample_at
            .map(|deadline| deadline.saturating_duration_since(Instant::now()))
            .unwrap_or(Duration::from_secs(60));
        let timeout =
            sample_timeout.min(next_activity_poll.saturating_duration_since(Instant::now()));
        match commands.recv_timeout(timeout) {
            Ok(command) => accept_command(command, &mut pending, &stop_requested),
            Err(RecvTimeoutError::Timeout) => {
                if next_sample_at.is_some_and(|deadline| Instant::now() >= deadline)
                    && !sample(
                        SamplingKind::Scheduled,
                        device_index,
                        interval,
                        &mut monitor,
                        &events,
                        &stop_requested,
                        &mut next_sample_at,
                    )
                {
                    break;
                }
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
        RuntimeCommand::SampleNow => pending.sample_now = true,
        RuntimeCommand::ForceCurrentPosition => pending.force_position = true,
        RuntimeCommand::Stop => {
            stop_requested.store(true, Ordering::Release);
            pending.stop = true;
        }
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
    device_index: i32,
    interval: Duration,
    monitor: &mut Monitor,
    events: &Sender<RuntimeEvent>,
    stop_requested: &AtomicBool,
    next_sample_at: &mut Option<Instant>,
) -> bool {
    if !send_event(
        events,
        RuntimeEvent::SamplingStarted {
            kind: SamplingKind::Calibration,
        },
    ) {
        return false;
    }

    let capture = camera::capture_batch(device_index, || stop_requested.load(Ordering::Acquire));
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
            *next_sample_at = Some(deadline_after_calibration(completed_at, interval));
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

fn sample(
    kind: SamplingKind,
    device_index: i32,
    interval: Duration,
    monitor: &mut Monitor,
    events: &Sender<RuntimeEvent>,
    stop_requested: &AtomicBool,
    next_sample_at: &mut Option<Instant>,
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
    let capture = camera::capture_batch(device_index, || stop_requested.load(Ordering::Acquire));
    if stop_requested.load(Ordering::Acquire) {
        return false;
    }

    let result = match capture {
        Ok(capture) => {
            monitor.record_capture_success(SystemTime::now());
            monitor.sample(&capture.frames).map(|estimate| {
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
        interval,
    ));

    match result {
        Ok((estimate, state)) => {
            if estimate.has_confident_position(60.0) {
                send_event(events, RuntimeEvent::EstimateUpdated { estimate, state })
            } else {
                *next_sample_at = None;
                send_event(
                    events,
                    RuntimeEvent::PositionConfirmationRequired { estimate, state },
                )
            }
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

fn validate_interval(interval: Duration) -> io::Result<()> {
    if interval.is_zero() {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "sample interval must be greater than zero",
        ))
    } else {
        Ok(())
    }
}

fn is_user_active(idle: Duration) -> bool {
    idle < INACTIVITY_TIMEOUT
}

#[cfg(test)]
mod tests {
    use std::{
        io,
        time::{Duration, Instant},
    };

    use super::{
        MonitorRuntime, PendingCommands, RuntimeCommand, RuntimeEvent, SamplingKind,
        accept_command, deadline_after_calibration, deadline_after_sample, is_user_active,
        validate_interval,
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
    fn interval_must_be_nonzero() {
        assert_eq!(
            validate_interval(Duration::ZERO).unwrap_err().kind(),
            io::ErrorKind::InvalidInput
        );
        assert!(validate_interval(Duration::from_secs(1)).is_ok());
    }

    #[test]
    fn user_becomes_inactive_at_five_minutes_without_input() {
        assert!(is_user_active(Duration::from_secs(299)));
        assert!(!is_user_active(Duration::from_secs(300)));
        assert!(!is_user_active(Duration::from_secs(301)));
    }

    #[test]
    fn worker_requests_calibration_and_reports_capture_failure_without_operation_error() {
        let mut runtime = MonitorRuntime::start(-1).unwrap();
        assert!(matches!(
            runtime.recv_timeout(Duration::from_secs(1)).unwrap(),
            RuntimeEvent::CalibrationRequired
        ));

        runtime
            .send(RuntimeCommand::Calibrate(DeskPosition::Sitting))
            .unwrap();
        let event = runtime.recv_timeout(Duration::from_secs(1)).unwrap();
        let event = if matches!(event, RuntimeEvent::ActivityUnavailable { .. }) {
            runtime.recv_timeout(Duration::from_secs(1)).unwrap()
        } else {
            event
        };
        assert!(matches!(
            event,
            RuntimeEvent::SamplingStarted {
                kind: SamplingKind::Calibration
            }
        ));
        assert!(matches!(
            runtime.recv_timeout(Duration::from_secs(1)).unwrap(),
            RuntimeEvent::CaptureFailed {
                operation: super::Operation::Calibration,
                state,
            } if state.last_capture_error.is_some()
        ));
        assert!(matches!(
            runtime.recv_timeout(Duration::from_secs(1)).unwrap(),
            RuntimeEvent::CalibrationRequired
        ));

        runtime.stop();
        assert!(matches!(runtime.try_recv(), Ok(RuntimeEvent::Stopped)));
    }
}
