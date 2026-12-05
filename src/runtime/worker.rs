use std::{
    io,
    sync::Arc,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    camera::CameraCaptureWorker,
    config::{AppConfig, ConfigStore},
    detection::DetectionSession,
    domain::MotionStatus,
    history::{HistoryStore, StandingGoalAchievement},
    osal::{self, activity::ActivitySource, camera::CameraBackend, suspend::SuspendDetector},
};

use super::{
    RuntimeEvent,
    commands::RuntimeCommand,
    events::{RuntimeEventReceiver, RuntimeEventSender, event_channel},
    state::{MonitorState, ObservationSample, append_observation},
};

const CAMERA_NO_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
const CAMERA_STALE_WARNING: &str =
    "Camera capture has stopped delivering frames; desk position may be out of date.";
const ACTIVITY_RETRY_INITIAL: Duration = Duration::from_secs(1);
const ACTIVITY_RETRY_MAX: Duration = Duration::from_secs(60);
const ACTIVITY_PENDING: &str = "waiting for a successful activity check";

type ActivitySourceFactory = Box<dyn FnMut() -> io::Result<Box<dyn ActivitySource>> + Send>;

#[derive(Clone, Copy)]
struct ActivitySampleTime {
    monotonic: Instant,
    wall_unix: i64,
}

pub struct MonitorRuntime {
    commands: Sender<RuntimeCommand>,
    events: RuntimeEventReceiver,
    worker: Option<JoinHandle<()>>,
}

impl MonitorRuntime {
    pub fn start(config: AppConfig, store: ConfigStore) -> io::Result<Self> {
        config
            .validate()
            .map_err(|message| io::Error::new(io::ErrorKind::InvalidInput, message))?;
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = event_channel();
        let worker = thread::Builder::new()
            .name("deskeye-runtime".into())
            .spawn(move || Worker::new(config, store, command_rx, event_tx).run())?;
        Ok(Self {
            commands: command_tx,
            events: event_rx,
            worker: Some(worker),
        })
    }

    pub fn send(&self, command: RuntimeCommand) -> Result<(), mpsc::SendError<RuntimeCommand>> {
        self.commands.send(command)
    }

    pub fn command_sender(&self) -> Sender<RuntimeCommand> {
        self.commands.clone()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<RuntimeEvent, RecvTimeoutError> {
        self.events.recv_timeout(timeout)
    }

    pub fn try_recv(&self) -> Result<RuntimeEvent, TryRecvError> {
        self.events.try_recv()
    }

    pub fn stop(&mut self) {
        let _ = self.commands.send(RuntimeCommand::Shutdown);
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

struct Worker {
    config: AppConfig,
    store: ConfigStore,
    commands: Receiver<RuntimeCommand>,
    events: RuntimeEventSender,
    state: MonitorState,
    camera: Option<CameraCaptureWorker>,
    camera_backend: Arc<dyn CameraBackend>,
    detection: DetectionSession,
    activity: Option<Box<dyn ActivitySource>>,
    activity_factory: ActivitySourceFactory,
    activity_retry_delay: Duration,
    activity_failure_reported: bool,
    last_activity_sample: Option<ActivitySampleTime>,
    next_frame_at: Instant,
    next_activity_at: Instant,
    next_goal_check_at: Instant,
    next_reconnect_at: Instant,
    capture_started_at: Option<Instant>,
    capture_unavailable_since: Option<Instant>,
    capture_stale_reported: bool,
    capture_recovery_warning_pending: bool,
    capture_recovery_warning_active: bool,
    last_processed_frame_at: Option<Instant>,
    history: Option<HistoryStore>,
    open_history_session: Option<i64>,
    last_history_checkpoint: i64,
    last_history_input_at: Option<i64>,
    suspend_detector: Box<dyn SuspendDetector>,
    shutdown: bool,
    sitting_reminder_id: u64,
    sitting_reminder_notified: bool,
    sitting_reminder_snoozed_until: Option<Instant>,
    sitting_reminder_since: Option<Instant>,
}

/// Selected backends and storage are supplied once, keeping desktop services
/// out of runtime tests and concrete backend choices out of runtime behavior.
struct WorkerSources {
    activity_factory: ActivitySourceFactory,
    history: io::Result<HistoryStore>,
    camera: Arc<dyn CameraBackend>,
    suspend: Box<dyn SuspendDetector>,
}

impl Worker {
    fn new(
        config: AppConfig,
        store: ConfigStore,
        commands: Receiver<RuntimeCommand>,
        events: RuntimeEventSender,
    ) -> Self {
        let history = osal::default_history_path().and_then(|path| {
            HistoryStore::open(path).map_err(|error| io::Error::other(error.to_string()))
        });
        Self::with_sources(
            config,
            store,
            commands,
            events,
            WorkerSources {
                activity_factory: Box::new(osal::activity_source),
                history,
                camera: osal::camera_backend(),
                suspend: osal::suspend_detector(),
            },
        )
    }

    fn with_sources(
        config: AppConfig,
        store: ConfigStore,
        commands: Receiver<RuntimeCommand>,
        events: RuntimeEventSender,
        sources: WorkerSources,
    ) -> Self {
        let now = Instant::now();
        let detection = DetectionSession::new(
            Duration::from_secs(config.detection.minimum_motion_duration),
            Duration::from_secs(config.detection.stability_duration),
        );
        let mut activity_factory = sources.activity_factory;
        let activity_result = activity_factory();
        let (activity, activity_error) = match activity_result {
            Ok(source) => (Some(source), None),
            Err(error) => (None, Some(error)),
        };
        let mut state = MonitorState {
            activity: super::ActivityStatus::Unavailable(ACTIVITY_PENDING.into()),
            ..MonitorState::default()
        };
        let history = match sources.history {
            Ok(history) => Some(history),
            Err(error) => {
                let message = format!("statistics history unavailable: {error}");
                state
                    .warnings
                    .set(super::WarningCategory::History, Some(message.clone()));
                let _ = events.send(RuntimeEvent::WarningChanged {
                    category: super::WarningCategory::History,
                    message: Some(message),
                });
                None
            }
        };
        state.capture.configured_fps = config.camera.processing_fps;
        let mut worker = Self {
            config,
            store,
            commands,
            events,
            state,
            camera: None,
            camera_backend: sources.camera,
            detection,
            activity,
            activity_factory,
            activity_retry_delay: ACTIVITY_RETRY_INITIAL,
            activity_failure_reported: false,
            last_activity_sample: None,
            next_frame_at: now,
            next_activity_at: now,
            next_goal_check_at: now,
            next_reconnect_at: now,
            capture_started_at: None,
            capture_unavailable_since: None,
            capture_stale_reported: false,
            capture_recovery_warning_pending: false,
            capture_recovery_warning_active: false,
            last_processed_frame_at: None,
            history,
            open_history_session: None,
            last_history_checkpoint: 0,
            last_history_input_at: None,
            suspend_detector: sources.suspend,
            shutdown: false,
            sitting_reminder_id: 0,
            sitting_reminder_notified: false,
            sitting_reminder_snoozed_until: None,
            sitting_reminder_since: None,
        };
        if let Some(error) = activity_error {
            worker.handle_activity_failure(error, now, unix_now());
        } else {
            worker.update_timer_pause(now);
        }
        worker
    }

    fn run(mut self) {
        self.publish_state();
        while !self.shutdown {
            self.process_due_goal_check();
            self.process_due_activity();
            self.process_due_camera();
            self.update_sitting_reminder(Instant::now());
            self.wait_for_command();
        }
        if let Some(last_input) = self.last_history_input_at
            && self.activity_is_eligible()
        {
            if let Some(history) = &mut self.history {
                let _ = history.trim_after(last_input);
            }
            self.open_history_session = None;
        } else {
            self.end_history_session(unix_now());
        }
        let _ = self.events.send(RuntimeEvent::Stopped);
    }

    fn wait_for_command(&mut self) {
        let now = Instant::now();
        let mut deadline = self.next_activity_at;
        deadline = deadline.min(self.next_goal_check_at);
        if self.state.camera_index.is_some() {
            deadline = deadline.min(if self.camera.is_some() {
                self.next_frame_at
            } else {
                self.next_reconnect_at
            });
        }
        deadline = deadline.min(now + Duration::from_millis(250));
        let timeout = deadline.saturating_duration_since(now);
        match self.commands.recv_timeout(timeout) {
            Ok(command) => self.handle_command(command),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => self.shutdown = true,
        }
        while !self.shutdown {
            match self.commands.try_recv() {
                Ok(command) => self.handle_command(command),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.shutdown = true;
                    break;
                }
            }
        }
    }

    fn handle_command(&mut self, command: RuntimeCommand) {
        match command {
            RuntimeCommand::DiscoverCameras => {
                let (devices, error) = match self.camera_backend.available_devices() {
                    Ok(devices) => (devices, None),
                    Err(error) => (Vec::new(), Some(error.to_string())),
                };
                let _ = self
                    .events
                    .send(RuntimeEvent::CamerasDiscovered(super::CameraDiscovery {
                        devices,
                        error,
                    }));
            }
            RuntimeCommand::SetInitialPosition(position) => {
                self.end_history_session(unix_now());
                self.last_history_input_at = Some(unix_now());
                self.state.position = Some(position);
                self.state.paused_position_elapsed = None;
                self.acknowledge_capture_recovery_warning();
                self.clear_sitting_reminder();
                self.state.position_since = (!self.state.timer_paused).then(Instant::now);
                self.start_history_session(position, unix_now());
                self.reset_motion();
                self.publish_state();
            }
            RuntimeCommand::FlipPosition => {
                if let Some(position) = self.state.position {
                    self.end_history_session(unix_now());
                    self.last_history_input_at = Some(unix_now());
                    self.state.position = Some(position.opposite());
                    self.state.paused_position_elapsed = None;
                    self.acknowledge_capture_recovery_warning();
                    self.clear_sitting_reminder();
                    self.state.position_since = (!self.state.timer_paused).then(Instant::now);
                    self.start_history_session(position.opposite(), unix_now());
                    self.reset_motion();
                    self.publish_state();
                }
            }
            RuntimeCommand::LoadHistory(selected) => self.publish_history(selected),
            RuntimeCommand::ClearHistory => match self.history.as_mut().map(HistoryStore::clear) {
                Some(Ok(())) => {
                    self.open_history_session = None;
                    if let Some(position) = self.state.position {
                        self.start_history_session(position, unix_now());
                    }
                    self.publish_history(None);
                }
                Some(Err(error)) => {
                    self.publish_history_error(super::HistoryLoadError::Failed(error.to_string()))
                }
                None => self.publish_history_error(super::HistoryLoadError::Unavailable(
                    "statistics history is unavailable".into(),
                )),
            },
            RuntimeCommand::ApplyConfig { request_id, config } => {
                self.apply_config(request_id, config)
            }
            RuntimeCommand::SnoozeReminder { reminder_id } => {
                if reminder_id == self.sitting_reminder_id
                    && self.state.sitting_reminder_active
                    && self.config.user.sitting_reminder_snooze_minutes > 0
                {
                    self.sitting_reminder_snoozed_until = Some(
                        Instant::now()
                            + Duration::from_secs(
                                self.config.user.sitting_reminder_snooze_minutes * 60,
                            ),
                    );
                    self.sitting_reminder_notified = true;
                }
            }
            RuntimeCommand::Shutdown => self.shutdown = true,
        }
    }

    fn apply_config(&mut self, request_id: u64, config: AppConfig) {
        if let Err(message) = config.validate() {
            self.reject_config(request_id, config, message);
            return;
        }
        if let Err(error) = self.store.save(&config) {
            self.reject_config(
                request_id,
                config,
                format!("could not save configuration: {error}"),
            );
            return;
        }
        let submitted_config = config.clone();
        let camera_changed = config.camera.device_index != self.config.camera.device_index;
        let processing_rate_changed =
            config.camera.processing_fps != self.config.camera.processing_fps;
        self.config = config;
        self.check_standing_goal();
        if self.config.user.sitting_reminder_minutes == 0 {
            self.clear_sitting_reminder();
        }
        self.state.capture.configured_fps = self.config.camera.processing_fps;
        self.detection.set_transition_settings(
            Duration::from_secs(self.config.detection.minimum_motion_duration),
            Duration::from_secs(self.config.detection.stability_duration),
        );
        if camera_changed || processing_rate_changed || self.camera.is_none() {
            let now = Instant::now();
            let was_available = self.state.camera_connected;
            if camera_changed {
                self.end_history_session(unix_now());
                self.state.position = None;
                self.state.position_since = None;
                self.state.paused_position_elapsed = None;
                self.set_warning(super::WarningCategory::Camera, None);
                self.set_camera_missed_movement(false);
                self.capture_recovery_warning_active = false;
                self.capture_recovery_warning_pending = false;
                self.capture_unavailable_since = None;
                self.capture_stale_reported = false;
            } else if was_available {
                self.capture_recovery_warning_pending = true;
            }
            self.set_capture_available(false, now, unix_now());
            if camera_changed {
                self.capture_recovery_warning_pending = false;
            }
            self.capture_started_at = None;
            // Dropping the worker joins its thread; a stuck OpenCV read can
            // therefore block reconfiguration here despite the watchdog.
            self.camera.take();
            self.state.camera_index = self.config.camera.device_index;
            if self.config.camera.device_index.is_none() {
                self.capture_unavailable_since = None;
            }
            self.update_timer_pause(now);
            self.reset_motion();
            self.next_reconnect_at = now;
        }
        self.next_frame_at = Instant::now();
        let _ = self.events.send(RuntimeEvent::ConfigurationApplied {
            request_id,
            config: submitted_config,
        });
        self.publish_state();
    }

    fn reject_config(&mut self, request_id: u64, config: AppConfig, message: String) {
        let _ = self.events.send(RuntimeEvent::ConfigurationRejected {
            request_id,
            config,
            message,
        });
    }

    fn start_camera_worker(&mut self) {
        let Some(index) = self.config.camera.device_index else {
            return;
        };
        if self.state.warnings.camera.is_some() {
            self.state.capture.reconnects = self.state.capture.reconnects.saturating_add(1);
        }
        let started_at = Instant::now();
        self.capture_started_at = Some(started_at);
        self.set_capture_available(false, started_at, unix_now());
        match CameraCaptureWorker::start_with_backend(
            index,
            self.config.camera.processing_fps,
            Arc::clone(&self.camera_backend),
        ) {
            Ok(camera) => {
                self.camera = Some(camera);
                self.state.camera_index = Some(index);
                self.state.camera_connected = false;
                self.next_frame_at = Instant::now() + Duration::from_millis(50);
                self.publish_state();
            }
            Err(error) => {
                self.camera = None;
                self.capture_started_at = None;
                self.capture_recovery_warning_pending = true;
                self.state.camera_index = Some(index);
                self.state.camera_connected = false;
                self.set_warning(
                    super::WarningCategory::Camera,
                    Some(format!("could not start camera {index}: {error}")),
                );
                self.next_reconnect_at = Instant::now() + Duration::from_secs(5);
                self.publish_state();
            }
        }
    }

    fn process_due_camera(&mut self) {
        if self.config.camera.device_index.is_none() {
            return;
        }
        let now = Instant::now();
        if self.camera.is_none() {
            if now >= self.next_reconnect_at {
                self.start_camera_worker();
            }
            return;
        }
        if now < self.next_frame_at {
            return;
        }
        let capture_status = self.camera.as_ref().expect("camera checked").status();
        self.state.capture.frames_received = capture_status.received_frames;
        self.state.capture.dropped_frame_updates = capture_status.replaced_frames;
        self.state.capture.last_frame_received_at = capture_status.last_received_at;
        self.state.capture.measured_frame_interval = capture_status.measured_interval;
        self.state.capture.frame_dimensions = capture_status.dimensions;
        self.state.capture.last_read_duration = capture_status.last_read_duration;
        if let Some(error) = capture_status.error
            && !capture_status.running
        {
            self.capture_started_at = None;
            self.capture_recovery_warning_pending = true;
            let unavailable_at = capture_status
                .last_received_at
                .filter(|received_at| {
                    now.saturating_duration_since(*received_at) >= CAMERA_NO_FRAME_TIMEOUT
                })
                .unwrap_or(now);
            self.capture_unavailable_since.get_or_insert(unavailable_at);
            self.set_capture_available(
                false,
                now,
                capture_loss_unix_time(now, capture_status.last_received_at),
            );
            self.camera.take();
            self.state.camera_connected = false;
            self.set_warning(
                super::WarningCategory::Camera,
                Some(format!("camera capture failed: {error}")),
            );
            self.next_reconnect_at = now + Duration::from_secs(5);
            self.reset_motion();
            self.publish_state();
            return;
        }
        let capture_started_at = self.capture_started_at.unwrap_or(now);
        let capture_stale =
            capture_has_timed_out(capture_started_at, capture_status.last_received_at, now);
        let stale_warning_new = capture_stale && !self.capture_stale_reported;
        if capture_stale {
            self.capture_recovery_warning_pending = true;
            if stale_warning_new {
                self.capture_stale_reported = true;
                self.set_warning(
                    super::WarningCategory::Camera,
                    Some(CAMERA_STALE_WARNING.into()),
                );
            }
        } else if capture_status.last_received_at.is_some() {
            self.capture_stale_reported = false;
        }
        let capture_available =
            capture_status.connected && capture_status.last_received_at.is_some() && !capture_stale;
        if !capture_available {
            let unavailable_at = if capture_stale {
                capture_status
                    .last_received_at
                    .unwrap_or(capture_started_at)
            } else {
                now
            };
            self.capture_unavailable_since.get_or_insert(unavailable_at);
        }
        self.set_capture_available(
            capture_available,
            now,
            capture_loss_unix_time(now, capture_status.last_received_at),
        );
        if stale_warning_new {
            self.publish_state();
        }
        if capture_stale {
            // This only pauses accounting and reports stale capture. Do not
            // replace the worker: joining one blocked in OpenCV may itself
            // block indefinitely, so recovery is limited to that same worker.
            self.next_frame_at = now + Duration::from_millis(50);
            return;
        }
        let Some(frame) = self.camera.as_ref().expect("camera checked").take_latest() else {
            self.next_frame_at = now + Duration::from_millis(50);
            return;
        };
        self.next_frame_at =
            now + Duration::from_secs_f64(1.0 / f64::from(self.config.camera.processing_fps));
        if self.state.position.is_none() {
            return;
        }
        let analysis_started = Instant::now();
        match self.detection.process(
            &frame.image,
            frame.received_at,
            self.state.position.unwrap(),
        ) {
            Ok(observation) => {
                self.state.capture.last_analysis_duration = Some(analysis_started.elapsed());
                self.state.capture.frames_processed =
                    self.state.capture.frames_processed.saturating_add(1);
                let frame_interval = self
                    .last_processed_frame_at
                    .map(|previous| frame.received_at.saturating_duration_since(previous));
                self.last_processed_frame_at = Some(frame.received_at);
                self.apply_motion(observation, frame.received_at, frame_interval);
            }
            Err(error) => {
                self.state.capture.last_analysis_duration = Some(analysis_started.elapsed());
                self.reset_motion();
                self.set_warning(
                    super::WarningCategory::Motion,
                    Some(format!("motion analysis failed: {error}")),
                );
                self.publish_state();
            }
        }
    }

    fn apply_motion(
        &mut self,
        observation: crate::detection::SessionObservation,
        at: Instant,
        frame_interval: Option<Duration>,
    ) {
        if self.state.position.is_none() {
            return;
        }
        let evidence = observation.evidence;
        self.set_warning(super::WarningCategory::Motion, None);
        self.state.latest_motion = Some(evidence);
        if let Some(transition) = observation.transition {
            self.end_history_session(unix_now());
            self.state.position = Some(transition.to);
            self.state.paused_position_elapsed = None;
            self.state.position_since = (!self.state.timer_paused).then_some(at);
            if transition.to == crate::domain::DeskPosition::Standing {
                self.clear_sitting_reminder();
            }
            self.start_history_session(transition.to, unix_now());
        }
        // The dashboard reports live motion as soon as the tracker sees it.
        // The transition detector independently enforces the configured
        // minimum duration and stability before changing the position.
        self.state.motion_status = observation.status;
        self.state.transition_progress = observation.progress;
        append_observation(
            &mut self.state.recent_observations,
            ObservationSample {
                received_at: at,
                frame_interval,
                evidence,
                status: self.state.motion_status,
                transition: self.state.transition_progress,
            },
        );
        self.publish_state();
    }

    fn process_due_activity(&mut self) {
        let now = Instant::now();
        if now < self.next_activity_at {
            return;
        }
        if self.activity.is_none() {
            match (self.activity_factory)() {
                Ok(activity) => {
                    self.activity = Some(activity);
                    self.next_activity_at = Instant::now();
                }
                Err(_) => self.schedule_activity_retry(Instant::now()),
            }
            return;
        }
        let result = self
            .activity
            .as_mut()
            .expect("activity source checked")
            .idle_duration();
        let sample_at = Instant::now();
        match result {
            Ok(idle) => {
                self.next_activity_at =
                    sample_at + Duration::from_secs(self.config.activity.poll_interval);
                self.apply_activity_sample(idle, sample_at, unix_now());
            }
            Err(error) => self.handle_activity_failure(error, sample_at, unix_now()),
        }
    }

    fn apply_activity_sample(&mut self, idle: Duration, at: Instant, wall_unix: i64) {
        self.activity_retry_delay = ACTIVITY_RETRY_INITIAL;
        self.activity_failure_reported = false;
        let active = idle < Duration::from_secs(self.config.activity.inactivity_timeout);
        self.last_activity_sample = Some(ActivitySampleTime {
            monotonic: at,
            wall_unix,
        });
        let status = if active {
            super::ActivityStatus::Active
        } else {
            super::ActivityStatus::Inactive
        };
        let changed = self.transition_activity_status(status, at);
        let warning_cleared = self.clear_warning(super::WarningCategory::Activity);
        self.sync_history_activity(idle, at, wall_unix);
        if changed || warning_cleared {
            self.publish_state();
        }
    }

    fn transition_activity_status(&mut self, status: super::ActivityStatus, at: Instant) -> bool {
        if self.state.activity == status {
            return false;
        }
        let was_active = self.activity_is_eligible();
        let was_unavailable = matches!(self.state.activity, super::ActivityStatus::Unavailable(_));
        let is_unavailable = matches!(status, super::ActivityStatus::Unavailable(_));
        let is_inactive = status == super::ActivityStatus::Inactive;
        let is_active = status == super::ActivityStatus::Active;
        self.state.activity = status;
        if is_inactive || is_unavailable || was_unavailable && is_active {
            self.clear_sitting_reminder();
        }
        if was_unavailable && is_active {
            // Activity outages freeze the visible timer, but recovery starts
            // a fresh position interval rather than restoring old elapsed time.
            self.state.paused_position_elapsed = None;
        }
        self.update_timer_pause(at);
        if is_active && !was_active {
            self.start_sitting_reminder_countdown(at);
        }
        true
    }

    fn activity_is_eligible(&self) -> bool {
        self.state.activity == super::ActivityStatus::Active
    }

    fn update_timer_pause(&mut self, now: Instant) -> bool {
        let activity_paused = !self.activity_is_eligible();
        let inactive = self.state.activity == super::ActivityStatus::Inactive;
        let capture_paused = self.capture_unavailable_since.is_some();
        let paused = capture_paused || activity_paused;
        if paused == self.state.timer_paused {
            if paused && inactive {
                let reset = self.state.paused_position_elapsed.take().is_some()
                    || self.state.position_since.take().is_some();
                return reset;
            }
            return false;
        }
        self.state.timer_paused = paused;
        if paused {
            let paused_at = if capture_paused && !activity_paused {
                self.capture_unavailable_since.unwrap_or(now)
            } else {
                now
            };
            let preserve_elapsed = !inactive
                && (matches!(self.state.activity, super::ActivityStatus::Unavailable(_))
                    || (capture_paused && !activity_paused));
            self.state.paused_position_elapsed = if preserve_elapsed {
                self.state
                    .position_since
                    .map(|since| paused_at.saturating_duration_since(since))
                    .or(self.state.paused_position_elapsed)
            } else {
                None
            };
            self.state.position_since = None;
        } else {
            let paused_elapsed = self.state.paused_position_elapsed.take();
            self.state.position_since = self.state.position.map(|_| {
                paused_elapsed
                    .and_then(|elapsed| now.checked_sub(elapsed))
                    .unwrap_or(now)
            });
        }
        true
    }

    fn handle_activity_failure(&mut self, error: io::Error, failed_at: Instant, failed_wall: i64) {
        self.activity = None;
        let cutoff = self.last_activity_sample.unwrap_or(ActivitySampleTime {
            monotonic: failed_at,
            wall_unix: failed_wall,
        });
        let changed = self.transition_activity_status(
            super::ActivityStatus::Unavailable(error.to_string()),
            cutoff.monotonic,
        );
        if self.open_history_session.is_some() {
            self.end_history_session(cutoff.wall_unix);
            self.last_history_checkpoint = cutoff.wall_unix;
        }
        let report = !self.activity_failure_reported;
        if report {
            let message = format!("activity detection unavailable: {error}");
            self.set_warning(super::WarningCategory::Activity, Some(message));
            self.activity_failure_reported = true;
        }
        if changed || report {
            self.publish_state();
        }
        self.schedule_activity_retry(failed_at);
    }

    fn schedule_activity_retry(&mut self, now: Instant) {
        let delay = self.activity_retry_delay;
        self.next_activity_at = now + delay;
        self.activity_retry_delay = delay.saturating_mul(2).min(ACTIVITY_RETRY_MAX);
    }

    fn start_sitting_reminder_countdown(&mut self, at: Instant) {
        if self.state.camera_connected
            && self.state.position == Some(crate::domain::DeskPosition::Sitting)
            && self.config.user.sitting_reminder_minutes > 0
        {
            self.sitting_reminder_since = Some(at);
        }
    }

    fn set_capture_available(&mut self, available: bool, now: Instant, history_end: i64) {
        if self.state.camera_connected == available {
            if !available {
                self.capture_unavailable_since.get_or_insert(now);
            }
            if self.update_timer_pause(now) {
                self.publish_state();
            }
            return;
        }

        if available {
            if let Some(unavailable_since) = self.capture_unavailable_since.take() {
                let unavailable_for = now.saturating_duration_since(unavailable_since);
                if let Some(since) = &mut self.sitting_reminder_since {
                    *since += unavailable_for;
                }
                if let Some(until) = &mut self.sitting_reminder_snoozed_until {
                    *until += unavailable_for;
                }
            }
            self.state.camera_connected = true;
            if self.capture_recovery_warning_pending {
                self.capture_recovery_warning_active = true;
                self.set_camera_missed_movement(true);
                self.capture_recovery_warning_pending = false;
            }
            self.set_warning(super::WarningCategory::Camera, None);
            self.update_timer_pause(now);
            if let Some(position) = self.state.position {
                self.start_history_session(position, unix_now());
            }
        } else {
            if self.state.camera_connected {
                self.capture_recovery_warning_pending = true;
            }
            self.end_history_session(history_end);
            self.state.camera_connected = false;
            self.capture_unavailable_since.get_or_insert(now);
            self.update_timer_pause(now);
        }
        self.publish_state();
    }

    fn acknowledge_capture_recovery_warning(&mut self) {
        if !self.capture_recovery_warning_active {
            return;
        }
        self.capture_recovery_warning_active = false;
        self.set_camera_missed_movement(false);
    }

    fn set_warning(&mut self, category: super::WarningCategory, message: Option<String>) {
        if category == super::WarningCategory::CameraMissedMovement {
            self.set_camera_missed_movement(message.is_some());
            return;
        }
        if self.state.warnings.get(category) == message.as_deref() {
            return;
        }
        self.state.warnings.set(category, message.clone());
        let _ = self
            .events
            .send(RuntimeEvent::WarningChanged { category, message });
    }

    fn set_camera_missed_movement(&mut self, missed: bool) {
        if self.state.warnings.camera_missed_movement == missed {
            return;
        }
        let category = super::WarningCategory::CameraMissedMovement;
        let message = missed.then(|| super::state::CAMERA_MISSED_MOVEMENT_MESSAGE.to_owned());
        self.state.warnings.set(category, message.clone());
        let _ = self
            .events
            .send(RuntimeEvent::WarningChanged { category, message });
    }

    fn clear_warning(&mut self, category: super::WarningCategory) -> bool {
        let had_warning = self.state.warnings.get(category).is_some();
        if had_warning {
            self.set_warning(category, None);
        }
        had_warning
    }

    fn sync_history_activity(&mut self, idle: Duration, now: Instant, wall_now: i64) {
        let system_now = SystemTime::now();
        if self.suspend_detector.observe(now, system_now) {
            // Stop at the last durable checkpoint rather than counting the gap.
            self.end_history_session(self.last_history_checkpoint);
        }
        if !self.activity_is_eligible() {
            let last_input = wall_now.saturating_sub(idle.as_secs() as i64);
            self.last_history_input_at = Some(last_input);
            if let Some(history) = &mut self.history
                && let Err(error) = history.trim_after(last_input)
            {
                self.set_warning(
                    super::WarningCategory::History,
                    Some(format!("could not update statistics history: {error}")),
                );
            }
            self.open_history_session = None;
            self.last_history_checkpoint = last_input;
            self.check_standing_goal();
            return;
        }
        self.last_history_input_at = Some(wall_now.saturating_sub(idle.as_secs() as i64));

        if self.open_history_session.is_none()
            && let Some(position) = self.state.position
            && self.state.camera_connected
        {
            self.start_history_session(position, wall_now);
        }
        if let Some(id) = self.open_history_session
            && wall_now.saturating_sub(self.last_history_checkpoint) >= 5
        {
            if let Some(history) = &mut self.history
                && let Err(error) = history.checkpoint_session(id, wall_now)
            {
                self.set_warning(
                    super::WarningCategory::History,
                    Some(format!("could not save statistics checkpoint: {error}")),
                );
            }
            self.last_history_checkpoint = wall_now;
        }
        self.check_standing_goal();
    }

    fn process_due_goal_check(&mut self) {
        let now = Instant::now();
        if now < self.next_goal_check_at {
            return;
        }
        if self.suspend_detector.observe(now, SystemTime::now()) {
            self.end_history_session(self.last_history_checkpoint);
        }
        let standing_session_open = self.config.user.daily_standing_goal_minutes > 0
            && self.activity_is_eligible()
            && self.state.camera_connected
            && self.state.position == Some(crate::domain::DeskPosition::Standing)
            && self.open_history_session.is_some();
        self.next_goal_check_at = now
            + if standing_session_open {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(15)
            };
        let wall_now = unix_now();
        if let Some(id) = self.open_history_session
            && standing_session_open
        {
            match self
                .history
                .as_mut()
                .map(|history| history.checkpoint_session(id, wall_now))
            {
                Some(Ok(())) => self.last_history_checkpoint = wall_now,
                Some(Err(error)) => self.set_warning(
                    super::WarningCategory::History,
                    Some(format!("could not save statistics checkpoint: {error}")),
                ),
                None => {}
            }
        }
        self.check_standing_goal();
    }

    fn check_standing_goal(&mut self) {
        let goal_minutes = self.config.user.daily_standing_goal_minutes;
        if goal_minutes == 0 {
            return;
        }
        let date = chrono::Local::now().date_naive();
        let result = match self.history.as_mut() {
            Some(history) => match history.standing_goal_achieved_at(date, goal_minutes) {
                Ok(Some(achieved_at)) => history
                    .record_goal_achievement(date, goal_minutes, achieved_at)
                    .map(|inserted| {
                        inserted.then_some(StandingGoalAchievement {
                            date,
                            goal_minutes,
                            achieved_at_unix: achieved_at,
                        })
                    }),
                Ok(None) => return,
                Err(error) => Err(error),
            },
            None => return,
        };
        match result {
            Ok(Some(achievement)) => {
                let _ = self.events.send(RuntimeEvent::GoalAchieved(achievement));
            }
            Ok(None) => {}
            Err(error) => self.set_warning(
                super::WarningCategory::History,
                Some(format!("could not save standing goal achievement: {error}")),
            ),
        }
    }

    fn start_history_session(&mut self, position: crate::domain::DeskPosition, at: i64) {
        if !self.state.camera_connected || !self.activity_is_eligible() {
            return;
        }
        if let Some(history) = &mut self.history {
            match history.start_session(position, at) {
                Ok(id) => {
                    self.open_history_session = Some(id);
                    self.last_history_checkpoint = at;
                }
                Err(error) => {
                    self.open_history_session = None;
                    self.set_warning(
                        super::WarningCategory::History,
                        Some(format!("could not record statistics: {error}")),
                    );
                }
            }
        }
    }

    fn end_history_session(&mut self, at: i64) {
        if let Some(id) = self.open_history_session.take()
            && let Some(history) = &mut self.history
            && let Err(error) = history.finish_session(id, at)
        {
            self.set_warning(
                super::WarningCategory::History,
                Some(format!("could not finish statistics interval: {error}")),
            );
        }
    }

    fn publish_history(&mut self, selected_date: Option<chrono::NaiveDate>) {
        let today = chrono::Local::now().date_naive();
        let Some(history) = &self.history else {
            self.publish_history_error(super::HistoryLoadError::Unavailable(
                "statistics history is unavailable".into(),
            ));
            return;
        };
        let loaded = (|| -> rusqlite::Result<_> {
            let dates = history.dates(365)?;
            let summaries = dates
                .iter()
                .map(|date| history.summary(*date))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let achievements = history.goal_achievements()?;
            Ok((
                history.summary(today)?,
                dates,
                summaries,
                achievements,
                selected_date
                    .map(|date| history.summary(date))
                    .transpose()?,
            ))
        })();
        match loaded {
            Ok((today, dates, summaries, achievements, selected)) => {
                self.clear_warning(super::WarningCategory::History);
                let _ = self
                    .events
                    .send(RuntimeEvent::HistoryLoaded(Ok(super::HistorySnapshot {
                        today,
                        dates,
                        summaries,
                        achievements,
                        selected,
                    })));
            }
            Err(error) => {
                self.publish_history_error(super::HistoryLoadError::Failed(error.to_string()))
            }
        }
    }

    fn publish_history_error(&mut self, error: super::HistoryLoadError) {
        let message = match &error {
            super::HistoryLoadError::Unavailable(message)
            | super::HistoryLoadError::Failed(message) => message.clone(),
        };
        self.set_warning(super::WarningCategory::History, Some(message));
        let _ = self.events.send(RuntimeEvent::HistoryLoaded(Err(error)));
    }

    fn reset_motion(&mut self) {
        self.detection.reset();
        self.state.capture.tracking_resets = self.state.capture.tracking_resets.saturating_add(1);
        self.state.latest_motion = None;
        self.state.motion_status = MotionStatus::Observing;
        self.state.transition_progress = crate::domain::TransitionProgress::default();
        self.last_processed_frame_at = None;
    }

    fn clear_sitting_reminder(&mut self) -> bool {
        let was_active = self.state.sitting_reminder_active;
        if self.state.sitting_reminder_active {
            self.state.sitting_reminder_active = false;
            self.state.sitting_reminder_id = self.state.sitting_reminder_id.wrapping_add(1);
        }
        self.sitting_reminder_id = self.state.sitting_reminder_id;
        self.sitting_reminder_notified = false;
        self.sitting_reminder_snoozed_until = None;
        self.sitting_reminder_since = None;
        was_active
    }

    fn update_sitting_reminder(&mut self, now: Instant) {
        if matches!(self.state.activity, super::ActivityStatus::Unavailable(_)) {
            if self.clear_sitting_reminder() {
                self.publish_state();
            }
            return;
        }
        if self.capture_unavailable_since.is_some() && self.state.position.is_some() {
            return;
        }
        let eligible = self.state.camera_connected
            && self.activity_is_eligible()
            && self.state.position == Some(crate::domain::DeskPosition::Sitting)
            && self.config.user.sitting_reminder_minutes > 0;
        if !eligible {
            if self.clear_sitting_reminder() {
                self.publish_state();
            }
            return;
        }
        let started_at = *self.sitting_reminder_since.get_or_insert(now);
        let threshold = Duration::from_secs(self.config.user.sitting_reminder_minutes * 60);
        if now.saturating_duration_since(started_at) < threshold {
            if self.state.sitting_reminder_active {
                self.clear_sitting_reminder();
                self.publish_state();
            }
            return;
        }
        let was_active = self.state.sitting_reminder_active;
        if !self.state.sitting_reminder_active {
            self.sitting_reminder_id = self.sitting_reminder_id.wrapping_add(1);
            self.state.sitting_reminder_id = self.sitting_reminder_id;
            self.state.sitting_reminder_active = true;
            self.sitting_reminder_notified = false;
            self.sitting_reminder_snoozed_until = None;
        }
        let snooze_expired = self
            .sitting_reminder_snoozed_until
            .is_some_and(|until| now >= until);
        if !self.sitting_reminder_notified || snooze_expired {
            self.sitting_reminder_snoozed_until = None;
            self.sitting_reminder_notified = true;
            let _ = self
                .events
                .send(RuntimeEvent::ReminderNotificationRequested {
                    reminder_id: self.sitting_reminder_id,
                    snooze_minutes: self.config.user.sitting_reminder_snooze_minutes,
                });
        }
        if !was_active {
            self.publish_state();
        }
    }

    fn publish_state(&mut self) {
        // State snapshots are replaceable: avoid blocking capture or allowing
        // stale UI state to build up if a frontend temporarily stops reading.
        if self
            .events
            .send(RuntimeEvent::StateChanged(Box::new(self.state.clone())))
        {
            self.state.capture.dropped_state_snapshots =
                self.state.capture.dropped_state_snapshots.saturating_add(1);
        }
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

fn capture_has_timed_out(
    started_at: Instant,
    last_frame_at: Option<Instant>,
    now: Instant,
) -> bool {
    let reference = last_frame_at.unwrap_or(started_at);
    now.saturating_duration_since(reference) >= CAMERA_NO_FRAME_TIMEOUT
}

fn capture_loss_unix_time(now: Instant, last_frame_at: Option<Instant>) -> i64 {
    unix_now().saturating_sub(
        last_frame_at
            .map(|received_at| now.saturating_duration_since(received_at).as_secs() as i64)
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Condvar, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::osal::{
        camera,
        notifications::{ActionHandler, NotificationAction, Notifier, ReminderNotification},
    };
    use chrono::TimeZone;

    fn test_worker(
        config: AppConfig,
        store: ConfigStore,
        commands: Receiver<RuntimeCommand>,
        events: RuntimeEventSender,
    ) -> Worker {
        let mut worker = Worker::with_sources(
            config,
            store,
            commands,
            events,
            WorkerSources {
                activity_factory: Box::new(|| {
                    Ok(Box::new(FakeActivity(Ok(Duration::ZERO))) as Box<dyn ActivitySource>)
                }),
                history: Err(io::Error::other("test history disabled")),
                camera: Arc::new(NoCamera),
                suspend: Box::new(NoSuspend),
            },
        );
        worker.apply_activity_sample(Duration::ZERO, Instant::now(), unix_now());
        worker
    }

    fn worker_with_activity_factory(
        config: AppConfig,
        store: ConfigStore,
        commands: Receiver<RuntimeCommand>,
        events: RuntimeEventSender,
        activity_factory: ActivitySourceFactory,
    ) -> Worker {
        Worker::with_sources(
            config,
            store,
            commands,
            events,
            WorkerSources {
                activity_factory,
                history: Err(io::Error::other("test history disabled")),
                camera: Arc::new(NoCamera),
                suspend: Box::new(NoSuspend),
            },
        )
    }

    #[test]
    fn capture_watchdog_times_out_at_five_seconds_from_start_or_last_frame() {
        let started_at = Instant::now();
        assert!(!capture_has_timed_out(
            started_at,
            None,
            started_at + Duration::from_millis(4_999)
        ));
        assert!(capture_has_timed_out(
            started_at,
            None,
            started_at + CAMERA_NO_FRAME_TIMEOUT
        ));

        let last_frame_at = started_at + Duration::from_secs(20);
        assert!(!capture_has_timed_out(
            started_at,
            Some(last_frame_at),
            last_frame_at + Duration::from_millis(4_999)
        ));
        assert!(capture_has_timed_out(
            started_at,
            Some(last_frame_at),
            last_frame_at + CAMERA_NO_FRAME_TIMEOUT
        ));
    }

    #[test]
    fn capture_outage_pauses_position_history_and_reminder_time_then_recovers_with_warning() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.history = Some(HistoryStore::open(":memory:".into()).unwrap());
        let base = Instant::now();
        let history_start = unix_now() - 100;
        worker.state.activity = super::super::ActivityStatus::Active;
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.state.position_since = Some(base);
        worker.start_history_session(crate::domain::DeskPosition::Sitting, history_start);
        worker.sitting_reminder_since = Some(base);
        worker.sitting_reminder_snoozed_until = Some(base + Duration::from_secs(40));
        worker.state.sitting_reminder_active = true;
        worker.sitting_reminder_notified = true;

        let outage_at = base + Duration::from_secs(10);
        worker.capture_recovery_warning_pending = true;
        worker.set_capture_available(false, outage_at, history_start + 10);
        assert!(worker.state.timer_paused);
        assert_eq!(
            worker.state.position,
            Some(crate::domain::DeskPosition::Sitting)
        );
        assert!(worker.state.position_since.is_none());
        assert_eq!(
            worker
                .state
                .position_elapsed(outage_at + Duration::from_secs(600)),
            Some(Duration::from_secs(10))
        );
        assert!(worker.state.sitting_reminder_active);

        worker.update_sitting_reminder(outage_at + Duration::from_secs(600));
        assert_eq!(worker.sitting_reminder_since, Some(base));
        assert_eq!(
            worker.sitting_reminder_snoozed_until,
            Some(base + Duration::from_secs(40))
        );

        let recovered_at = base + Duration::from_secs(30);
        worker.set_capture_available(true, recovered_at, history_start + 30);
        assert!(!worker.state.timer_paused);
        assert_eq!(
            worker.state.position_since,
            Some(recovered_at - Duration::from_secs(10))
        );
        assert_eq!(
            worker
                .state
                .position_elapsed(recovered_at + Duration::from_secs(5)),
            Some(Duration::from_secs(15))
        );
        assert_eq!(
            worker.state.position,
            Some(crate::domain::DeskPosition::Sitting)
        );
        assert_eq!(
            worker.sitting_reminder_since,
            Some(base + Duration::from_secs(20))
        );
        assert_eq!(
            worker.sitting_reminder_snoozed_until,
            Some(base + Duration::from_secs(60))
        );
        assert!(worker.state.warnings.camera_missed_movement);

        worker.set_capture_available(
            true,
            recovered_at + Duration::from_secs(10),
            history_start + 40,
        );
        assert!(worker.state.warnings.camera_missed_movement);

        let history = worker.history.as_ref().unwrap();
        let total: u64 = history
            .dates(365)
            .unwrap()
            .into_iter()
            .map(|date| history.summary(date).unwrap().sitting_seconds)
            .sum();
        assert_eq!(total, 10, "history must not include the capture outage");
    }

    #[test]
    fn startup_stall_is_reported_and_same_worker_recovers_when_read_resumes() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        let gates = Arc::new((Mutex::new(vec![false, false]), Condvar::new()));
        let _release_reads_on_drop = ReleaseGatedReads(Arc::clone(&gates));
        worker.camera_backend = Arc::new(GatedCamera(Arc::clone(&gates)));
        worker.config.camera.device_index = Some(4);
        worker.start_camera_worker();
        wait_for_capture(&worker, |status| status.connected);

        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.capture_started_at = Some(Instant::now() - CAMERA_NO_FRAME_TIMEOUT);
        worker.next_frame_at = Instant::now();
        worker.process_due_camera();
        assert!(!worker.state.camera_connected);
        assert!(worker.state.timer_paused);
        assert_eq!(
            worker.state.position,
            Some(crate::domain::DeskPosition::Sitting)
        );
        assert_eq!(
            worker.state.warnings.camera.as_deref(),
            Some(CAMERA_STALE_WARNING)
        );

        release_read(&gates, 0);
        wait_for_capture(&worker, |status| {
            status.received_frames > 0 && status.running
        });
        worker.next_frame_at = Instant::now();
        worker.process_due_camera();
        assert!(worker.state.camera_connected);
        assert!(!worker.state.timer_paused);
        assert_eq!(
            worker.state.position,
            Some(crate::domain::DeskPosition::Sitting)
        );
        assert!(worker.state.warnings.camera_missed_movement);

        release_read(&gates, 1);
        wait_for_capture(&worker, |status| !status.running);
    }

    struct NoCamera;

    struct GatedCamera(Arc<(Mutex<Vec<bool>>, Condvar)>);

    struct GatedFrames {
        gates: Arc<(Mutex<Vec<bool>>, Condvar)>,
        reads: usize,
    }

    struct ReleaseGatedReads(Arc<(Mutex<Vec<bool>>, Condvar)>);

    impl Drop for ReleaseGatedReads {
        fn drop(&mut self) {
            release_read(&self.0, 0);
            release_read(&self.0, 1);
        }
    }

    fn release_read(gates: &Arc<(Mutex<Vec<bool>>, Condvar)>, index: usize) {
        let (released, ready) = &**gates;
        released.lock().unwrap()[index] = true;
        ready.notify_all();
    }

    fn wait_for_read(gates: &Arc<(Mutex<Vec<bool>>, Condvar)>, index: usize) {
        let (released, ready) = &**gates;
        let mut released = released.lock().unwrap();
        while !released[index] {
            released = ready.wait(released).unwrap();
        }
    }

    impl CameraBackend for GatedCamera {
        fn available_devices(&self) -> io::Result<Vec<camera::CameraDevice>> {
            Ok(vec![camera::CameraDevice { index: 4 }])
        }

        fn open(&self, _: i32, _: u32) -> io::Result<Box<dyn camera::FrameSource>> {
            Ok(Box::new(GatedFrames {
                gates: Arc::clone(&self.0),
                reads: 0,
            }))
        }
    }

    impl camera::FrameSource for GatedFrames {
        fn read(&mut self) -> io::Result<camera::CapturedFrame> {
            if self.reads >= 2 {
                return Err(io::Error::other("test capture completed"));
            }
            wait_for_read(&self.gates, self.reads);
            self.reads += 1;
            Ok(camera::CapturedFrame {
                image: opencv::core::Mat::default(),
                received_at: Instant::now(),
                sequence: 0,
                read_duration: Duration::ZERO,
            })
        }

        fn dimensions(&self) -> (i32, i32) {
            (640, 480)
        }
    }

    struct NoSuspend;

    impl SuspendDetector for NoSuspend {
        fn observe(&mut self, _: Instant, _: SystemTime) -> bool {
            false
        }
    }

    impl CameraBackend for NoCamera {
        fn available_devices(&self) -> io::Result<Vec<camera::CameraDevice>> {
            Ok(Vec::new())
        }

        fn open(&self, _: i32, _: u32) -> io::Result<Box<dyn camera::FrameSource>> {
            Err(io::Error::other("test camera unavailable"))
        }
    }

    struct RecoveringCamera {
        opens: Arc<AtomicUsize>,
        discovery_fails: bool,
    }

    impl CameraBackend for RecoveringCamera {
        fn available_devices(&self) -> io::Result<Vec<camera::CameraDevice>> {
            if self.discovery_fails {
                Err(io::Error::other("fake discovery failure"))
            } else {
                Ok(vec![camera::CameraDevice { index: 4 }])
            }
        }

        fn open(&self, index: i32, fps: u32) -> io::Result<Box<dyn camera::FrameSource>> {
            assert_eq!((index, fps), (4, 2));
            if self.opens.fetch_add(1, Ordering::SeqCst) == 0 {
                return Err(io::Error::other("fake camera disconnected"));
            }
            Ok(Box::new(ContinuousFrames))
        }
    }

    struct ContinuousFrames;

    impl camera::FrameSource for ContinuousFrames {
        fn read(&mut self) -> io::Result<camera::CapturedFrame> {
            thread::sleep(Duration::from_millis(1));
            Ok(camera::CapturedFrame {
                image: opencv::core::Mat::default(),
                received_at: Instant::now(),
                sequence: 0,
                read_duration: Duration::from_millis(1),
            })
        }

        fn dimensions(&self) -> (i32, i32) {
            (640, 480)
        }
    }

    fn wait_for_capture(worker: &Worker, condition: impl Fn(&camera::CameraCaptureStatus) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !condition(&worker.camera.as_ref().unwrap().status()) {
            assert!(
                Instant::now() < deadline,
                "capture worker did not reach expected status"
            );
            thread::yield_now();
        }
    }

    #[test]
    fn camera_discovery_uses_injected_backend_and_reports_errors() {
        for fails in [false, true] {
            let (_tx, commands) = mpsc::channel();
            let (events, received) = event_channel();
            let mut worker = test_worker(
                AppConfig::default(),
                ConfigStore::new("unused.toml".into()),
                commands,
                events,
            );
            worker.camera_backend = Arc::new(RecoveringCamera {
                opens: Arc::new(AtomicUsize::new(0)),
                discovery_fails: fails,
            });
            worker.handle_command(RuntimeCommand::DiscoverCameras);
            let discovery = std::iter::from_fn(|| received.try_recv().ok())
                .find_map(|event| match event {
                    RuntimeEvent::CamerasDiscovered(discovery) => Some(discovery),
                    _ => None,
                })
                .unwrap();
            if fails {
                assert!(discovery.devices.is_empty());
                assert_eq!(discovery.error.as_deref(), Some("fake discovery failure"));
            } else {
                assert_eq!(discovery.devices, vec![camera::CameraDevice { index: 4 }]);
                assert!(discovery.error.is_none());
            }
        }
    }

    #[test]
    fn runtime_shutdown_completes_with_an_unread_event_backlog() {
        let (commands, command_rx) = mpsc::channel();
        let (events, event_rx) = event_channel();
        for index in 0..32 {
            events.send(RuntimeEvent::WarningChanged {
                category: super::super::WarningCategory::History,
                message: Some(format!("queued warning {index}")),
            });
        }
        let worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            command_rx,
            events,
        );
        let worker = thread::spawn(move || worker.run());
        let mut runtime = MonitorRuntime {
            commands,
            events: event_rx,
            worker: Some(worker),
        };

        runtime.stop();

        assert!(
            std::iter::from_fn(|| runtime.try_recv().ok())
                .any(|event| matches!(event, RuntimeEvent::Stopped))
        );
    }

    #[test]
    fn runtime_reconnects_camera_after_backend_open_failure() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        let opens = Arc::new(AtomicUsize::new(0));
        worker.camera_backend = Arc::new(RecoveringCamera {
            opens: Arc::clone(&opens),
            discovery_fails: false,
        });
        worker.config.camera.device_index = Some(4);
        worker.start_camera_worker();
        wait_for_capture(&worker, |status| !status.running);
        worker.next_frame_at = Instant::now();
        worker.process_due_camera();
        assert!(worker.camera.is_none());
        assert!(!worker.state.camera_connected);
        assert!(
            worker
                .state
                .warnings
                .camera
                .as_deref()
                .unwrap()
                .contains("fake camera disconnected")
        );
        assert!(worker.next_reconnect_at > Instant::now());
        worker.process_due_camera();
        assert_eq!(opens.load(Ordering::SeqCst), 1);

        worker.next_reconnect_at = Instant::now();
        worker.process_due_camera();
        wait_for_capture(&worker, |status| status.received_frames > 0);
        worker.next_frame_at = Instant::now();
        worker.process_due_camera();
        assert!(worker.state.camera_connected);
        assert!(worker.state.warnings.camera_missed_movement);
        assert_eq!(worker.state.capture.reconnects, 1);
        assert_eq!(opens.load(Ordering::SeqCst), 2);
        worker.next_frame_at = Instant::now();
        worker.process_due_camera();
        assert!(worker.state.warnings.camera_missed_movement);
    }

    struct ReportSuspend;

    impl SuspendDetector for ReportSuspend {
        fn observe(&mut self, _: Instant, _: SystemTime) -> bool {
            true
        }
    }

    #[test]
    fn detected_suspend_closes_history_at_checkpoint_and_starts_a_new_interval() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.history = Some(HistoryStore::open(":memory:".into()).unwrap());
        worker.suspend_detector = Box::new(ReportSuspend);
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        let start = unix_now() - 120;
        worker.start_history_session(crate::domain::DeskPosition::Sitting, start);
        let previous_session = worker.open_history_session.unwrap();
        worker
            .history
            .as_mut()
            .unwrap()
            .checkpoint_session(previous_session, start + 20)
            .unwrap();
        worker.last_history_checkpoint = start + 20;

        worker.sync_history_activity(Duration::ZERO, Instant::now(), unix_now());
        assert_ne!(worker.open_history_session.unwrap(), previous_session);
        let history = worker.history.as_ref().unwrap();
        let total: u64 = history
            .dates(365)
            .unwrap()
            .into_iter()
            .map(|date| history.summary(date).unwrap().sitting_seconds)
            .sum();
        assert_eq!(total, 20, "the resumed gap must not enter history");
        assert!(worker.last_history_checkpoint >= start + 120);
    }

    #[test]
    fn reached_standing_goal_is_persisted_and_announced_only_once() {
        let (_commands, command_rx) = mpsc::channel();
        let (events, received) = event_channel();
        let mut config = AppConfig::default();
        config.user.daily_standing_goal_minutes = 1;
        let mut worker = test_worker(
            config,
            ConfigStore::new("unused.toml".into()),
            command_rx,
            events,
        );
        let date = chrono::Local::now().date_naive();
        let start = chrono::Local
            .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
            .earliest()
            .unwrap()
            .timestamp();
        let mut history = HistoryStore::open(":memory:".into()).unwrap();
        history
            .record_interval(
                crate::domain::DeskPosition::Standing,
                start + 10,
                start + 100,
            )
            .unwrap();
        worker.history = Some(history);
        let _ = std::iter::from_fn(|| received.try_recv().ok()).collect::<Vec<_>>();

        worker.check_standing_goal();
        worker.check_standing_goal();

        let achievements = worker
            .history
            .as_ref()
            .unwrap()
            .goal_achievements()
            .unwrap();
        assert_eq!(achievements.len(), 1);
        assert_eq!(achievements[0].date, date);
        assert_eq!(achievements[0].goal_minutes, 1);
        assert_eq!(achievements[0].achieved_at_unix, start + 70);
        let goal_events = std::iter::from_fn(|| received.try_recv().ok())
            .filter_map(|event| match event {
                RuntimeEvent::GoalAchieved(achievement) => Some(achievement),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(goal_events, achievements);
    }

    struct DeferredNotifier {
        fail: bool,
        action: Mutex<Option<ActionHandler>>,
    }

    impl Notifier for DeferredNotifier {
        fn show(&self, _: ReminderNotification, action: ActionHandler) -> io::Result<()> {
            if self.fail {
                Err(io::Error::other("fake delivery failure"))
            } else {
                *self.action.lock().unwrap() = Some(action);
                Ok(())
            }
        }
    }

    #[test]
    fn notification_failure_preserves_banner_and_late_snooze_is_validated() {
        let (commands, command_rx) = mpsc::channel();
        let (events, received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            command_rx,
            events,
        );
        let now = Instant::now();
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.sitting_reminder_since = Some(now);
        worker.update_sitting_reminder(now + Duration::from_secs(45 * 60));
        let request = std::iter::from_fn(|| received.try_recv().ok())
            .find_map(|event| match event {
                RuntimeEvent::ReminderNotificationRequested {
                    reminder_id,
                    snooze_minutes,
                } => Some(ReminderNotification {
                    reminder_id,
                    snooze_minutes,
                }),
                _ => None,
            })
            .unwrap();

        let failed = DeferredNotifier {
            fail: true,
            action: Mutex::new(None),
        };
        assert!(
            crate::notifications::show_with_notifier(&failed, commands.clone(), request).is_err()
        );
        assert!(worker.state.sitting_reminder_active);
        assert!(worker.commands.try_recv().is_err());

        let notifier = DeferredNotifier {
            fail: false,
            action: Mutex::new(None),
        };
        crate::notifications::show_with_notifier(&notifier, commands, request).unwrap();
        let callback = notifier.action.lock().unwrap().take().unwrap();
        callback(NotificationAction::Snooze);
        let command = worker.commands.try_recv().unwrap();
        worker.handle_command(command);
        assert!(worker.sitting_reminder_snoozed_until.is_some());
        assert!(worker.state.sitting_reminder_active);

        worker.clear_sitting_reminder();
        callback(NotificationAction::Snooze);
        let command = worker.commands.try_recv().unwrap();
        worker.handle_command(command);
        assert!(worker.sitting_reminder_snoozed_until.is_none());
        assert!(!worker.state.sitting_reminder_active);
    }

    struct FakeActivity(io::Result<Duration>);

    impl ActivitySource for FakeActivity {
        fn idle_duration(&mut self) -> io::Result<Duration> {
            std::mem::replace(&mut self.0, Ok(Duration::ZERO))
        }
    }

    #[test]
    fn activity_polling_handles_idle_active_and_provider_failure() {
        let (_tx, rx) = mpsc::channel();
        let (events, _rx) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new(std::env::temp_dir().join("unused-activity-test.toml")),
            rx,
            events,
        );
        worker.state.activity = super::super::ActivityStatus::Active;
        for (result, expected) in [
            (
                Ok(Duration::from_secs(300)),
                super::super::ActivityStatus::Inactive,
            ),
            (Ok(Duration::ZERO), super::super::ActivityStatus::Active),
        ] {
            worker.activity = Some(Box::new(FakeActivity(result)));
            worker.next_activity_at = Instant::now();
            worker.process_due_activity();
            assert_eq!(worker.state.activity, expected);
        }
        worker.activity = Some(Box::new(FakeActivity(Err(io::Error::other(
            "lost activity",
        )))));
        worker.next_activity_at = Instant::now();
        worker.process_due_activity();
        assert!(worker.activity.is_none());
        assert!(matches!(
            worker.state.activity,
            super::super::ActivityStatus::Unavailable(_)
        ));
    }

    #[test]
    fn startup_activity_unavailability_retries_and_restarts_eligibility_without_backfill() {
        let (_tx, commands) = mpsc::channel();
        let (events, received) = event_channel();
        let attempts = Arc::new(AtomicUsize::new(0));
        let factory_attempts = Arc::clone(&attempts);
        let mut worker = worker_with_activity_factory(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
            Box::new(
                move || match factory_attempts.fetch_add(1, Ordering::SeqCst) {
                    0 => Err(io::Error::other("activity source missing at startup")),
                    1 => Err(io::Error::other("activity source still missing")),
                    _ => Ok(Box::new(FakeActivity(Ok(Duration::ZERO))) as Box<dyn ActivitySource>),
                },
            ),
        );
        worker.history = Some(HistoryStore::open(":memory:".into()).unwrap());
        worker.config.user.sitting_reminder_minutes = 1;
        worker.state.camera_connected = true;
        worker.handle_command(RuntimeCommand::SetInitialPosition(
            crate::domain::DeskPosition::Sitting,
        ));

        assert!(matches!(
            worker.state.activity,
            super::super::ActivityStatus::Unavailable(_)
        ));
        assert!(worker.state.timer_paused);
        assert_eq!(worker.state.position_since, None);
        assert_eq!(worker.open_history_session, None);
        assert_eq!(worker.sitting_reminder_since, None);
        worker.update_sitting_reminder(Instant::now() + Duration::from_secs(3_600));
        assert!(!worker.state.sitting_reminder_active);
        assert_eq!(worker.sitting_reminder_since, None);

        worker.next_activity_at = Instant::now();
        worker.process_due_activity();
        assert!(worker.activity.is_none());
        assert!(worker.next_activity_at > Instant::now());
        assert_eq!(worker.activity_retry_delay, Duration::from_secs(4));

        worker.next_activity_at = Instant::now();
        worker.process_due_activity();
        assert!(worker.activity.is_some());
        assert!(
            worker.state.timer_paused,
            "a source handle alone is not an active sample"
        );

        let recovered_at = Instant::now() + Duration::from_secs(30);
        let recovered_wall = unix_now() + 30;
        worker.apply_activity_sample(Duration::ZERO, recovered_at, recovered_wall);
        assert_eq!(worker.state.activity, super::super::ActivityStatus::Active);
        assert!(!worker.state.timer_paused);
        assert_eq!(worker.state.position_since, Some(recovered_at));
        assert_eq!(
            worker
                .state
                .position_elapsed(recovered_at + Duration::from_secs(20)),
            Some(Duration::from_secs(20))
        );
        assert_eq!(worker.sitting_reminder_since, Some(recovered_at));
        assert!(!worker.state.sitting_reminder_active);
        assert!(worker.open_history_session.is_some());

        worker.update_sitting_reminder(recovered_at + Duration::from_secs(59));
        assert!(!worker.state.sitting_reminder_active);
        worker.update_sitting_reminder(recovered_at + Duration::from_secs(60));
        assert!(worker.state.sitting_reminder_active);

        let emitted_events = std::iter::from_fn(|| received.try_recv().ok()).collect::<Vec<_>>();
        let warnings = emitted_events
            .iter()
            .filter(|event| {
                matches!(event, RuntimeEvent::WarningChanged {
                    category: super::super::WarningCategory::Activity,
                    message: Some(message),
                } if message.contains("activity source missing"))
            })
            .count();
        assert_eq!(warnings, 1, "retry failures must not flood warning events");
        assert!(worker.activity_retry_delay <= ACTIVITY_RETRY_MAX);
    }

    #[test]
    fn activity_failure_freezes_display_and_history_then_restarts_timer_and_reminder() {
        let (_tx, commands) = mpsc::channel();
        let (events, received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.history = Some(HistoryStore::open(":memory:".into()).unwrap());
        worker.config.user.sitting_reminder_minutes = 1;
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        let position_started = Instant::now() - Duration::from_secs(60);
        worker.state.position_since = Some(position_started);
        let history_started = unix_now() - 100;
        worker.start_history_session(crate::domain::DeskPosition::Sitting, history_started);
        worker.sitting_reminder_since = Some(position_started);
        worker.sitting_reminder_snoozed_until = Some(position_started + Duration::from_secs(120));
        worker.state.sitting_reminder_active = true;
        worker.state.sitting_reminder_id = 42;
        worker.sitting_reminder_id = 42;
        worker.sitting_reminder_notified = true;

        let last_good_at = position_started + Duration::from_secs(40);
        let last_good_wall = history_started + 20;
        worker.apply_activity_sample(Duration::ZERO, last_good_at, last_good_wall);
        let failed_at = last_good_at + Duration::from_secs(25);
        worker.handle_activity_failure(
            io::Error::other("activity provider disconnected"),
            failed_at,
            last_good_wall + 25,
        );

        assert!(matches!(
            worker.state.activity,
            super::super::ActivityStatus::Unavailable(_)
        ));
        assert!(worker.state.timer_paused);
        assert_eq!(worker.state.position_since, None);
        assert_eq!(
            worker
                .state
                .position_elapsed(failed_at + Duration::from_secs(600)),
            Some(Duration::from_secs(40)),
            "activity detection and retry gaps must not accrue position time"
        );
        assert_eq!(worker.open_history_session, None);
        assert_eq!(worker.last_history_checkpoint, last_good_wall);
        let history = worker.history.as_ref().unwrap();
        let total: u64 = history
            .dates(365)
            .unwrap()
            .into_iter()
            .map(|date| history.summary(date).unwrap().sitting_seconds)
            .sum();
        assert_eq!(total, 20, "history must end at the last successful check");
        assert!(!worker.state.sitting_reminder_active);
        assert_ne!(worker.state.sitting_reminder_id, 42);
        assert_eq!(worker.sitting_reminder_since, None);
        assert_eq!(worker.sitting_reminder_snoozed_until, None);
        assert!(!worker.sitting_reminder_notified);
        worker.handle_command(RuntimeCommand::SnoozeReminder { reminder_id: 42 });
        assert_eq!(worker.sitting_reminder_snoozed_until, None);
        worker.update_sitting_reminder(failed_at + Duration::from_secs(600));
        assert!(!worker.state.sitting_reminder_active);
        assert_eq!(worker.sitting_reminder_since, None);
        assert!(
            std::iter::from_fn(|| received.try_recv().ok())
                .all(|event| !matches!(event, RuntimeEvent::ReminderNotificationRequested { .. })),
            "no reminder notification should remain eligible during an outage"
        );

        let recovered_at = failed_at + Duration::from_secs(30);
        worker.apply_activity_sample(Duration::ZERO, recovered_at, last_good_wall + 55);
        assert_eq!(worker.state.position_since, Some(recovered_at));
        assert_eq!(
            worker.state.position_elapsed(recovered_at),
            Some(Duration::ZERO)
        );
        assert_eq!(worker.sitting_reminder_since, Some(recovered_at));
        assert_eq!(worker.sitting_reminder_snoozed_until, None);
        assert!(!worker.state.sitting_reminder_active);
        assert_eq!(
            worker
                .state
                .position_elapsed(recovered_at + Duration::from_secs(10)),
            Some(Duration::from_secs(10))
        );
        worker.update_sitting_reminder(recovered_at + Duration::from_secs(59));
        assert!(!worker.state.sitting_reminder_active);
        worker.update_sitting_reminder(recovered_at + Duration::from_secs(60));
        assert!(worker.state.sitting_reminder_active);
        assert!(worker.next_activity_at > Instant::now());
    }

    #[test]
    fn inactive_activity_failure_recovers_only_after_a_successful_sample() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.history = Some(HistoryStore::open(":memory:".into()).unwrap());
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.state.position_since = Some(Instant::now() - Duration::from_secs(90));
        let inactive_at = Instant::now();
        let inactive_wall = unix_now();
        let idle = Duration::from_secs(worker.config.activity.inactivity_timeout);
        worker.apply_activity_sample(idle, inactive_at, inactive_wall);
        assert_eq!(
            worker.state.activity,
            super::super::ActivityStatus::Inactive
        );
        assert!(worker.state.timer_paused);
        assert_eq!(worker.state.paused_position_elapsed, None);
        assert_eq!(worker.open_history_session, None);
        assert!(!worker.state.sitting_reminder_active);

        worker.handle_activity_failure(
            io::Error::other("activity provider disconnected while inactive"),
            inactive_at + Duration::from_secs(5),
            inactive_wall + 5,
        );
        assert!(matches!(
            worker.state.activity,
            super::super::ActivityStatus::Unavailable(_)
        ));
        assert!(worker.state.timer_paused);
        assert_eq!(worker.state.paused_position_elapsed, None);
        assert_eq!(worker.open_history_session, None);

        let inactive_recovery_at = inactive_at + Duration::from_secs(20);
        worker.apply_activity_sample(idle, inactive_recovery_at, inactive_wall + 20);
        assert_eq!(
            worker.state.activity,
            super::super::ActivityStatus::Inactive
        );
        assert!(worker.state.timer_paused);
        assert_eq!(
            worker.state.position_elapsed(inactive_recovery_at),
            Some(Duration::ZERO)
        );
        assert_eq!(worker.open_history_session, None);
        assert!(!worker.state.sitting_reminder_active);

        let active_at = inactive_recovery_at + Duration::from_secs(10);
        worker.apply_activity_sample(Duration::ZERO, active_at, inactive_wall + 30);
        assert_eq!(worker.state.activity, super::super::ActivityStatus::Active);
        assert!(!worker.state.timer_paused);
        assert_eq!(worker.state.position_since, Some(active_at));
        assert!(worker.open_history_session.is_some());
        assert_eq!(worker.sitting_reminder_since, Some(active_at));
    }

    #[test]
    fn activity_provider_retry_backoff_is_capped() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.activity_retry_delay = Duration::from_secs(32);
        let first_retry = Instant::now();
        worker.schedule_activity_retry(first_retry);
        assert_eq!(
            worker.next_activity_at,
            first_retry + Duration::from_secs(32)
        );
        assert_eq!(worker.activity_retry_delay, ACTIVITY_RETRY_MAX);

        let second_retry = worker.next_activity_at;
        worker.schedule_activity_retry(second_retry);
        assert_eq!(worker.next_activity_at, second_retry + ACTIVITY_RETRY_MAX);
        assert_eq!(worker.activity_retry_delay, ACTIVITY_RETRY_MAX);
    }

    #[test]
    fn config_apply_rejects_invalid_values_before_persisting() {
        let temp =
            std::env::temp_dir().join(format!("deskeye-runtime-{}.toml", std::process::id()));
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, _event_rx) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new(temp.clone()),
            command_rx,
            event_tx,
        );
        let mut invalid = AppConfig::default();
        invalid.camera.processing_fps = 0;
        worker.apply_config(17, invalid.clone());
        assert_eq!(worker.config.camera.processing_fps, 2);
        assert!(!temp.exists());
        assert!(
            std::iter::from_fn(|| _event_rx.try_recv().ok()).any(|event| matches!(
                event,
                RuntimeEvent::ConfigurationRejected { request_id: 17, config, .. }
                    if config == invalid
            ))
        );
        drop(command_tx);
    }

    #[test]
    fn camera_selection_config_acknowledges_request_and_exact_submitted_config() {
        let temp = std::env::temp_dir().join(format!(
            "deskeye-camera-selection-{}-{}.toml",
            std::process::id(),
            unix_now()
        ));
        let (_command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new(temp.clone()),
            command_rx,
            event_tx,
        );
        let mut submitted = AppConfig::default();
        submitted.camera.device_index = Some(7);
        worker.apply_config(42, submitted.clone());

        assert!(
            std::iter::from_fn(|| event_rx.try_recv().ok()).any(|event| matches!(
                event,
                RuntimeEvent::ConfigurationApplied { request_id: 42, config }
                    if config == submitted
            ))
        );
        assert_eq!(worker.config, submitted);
        assert_eq!(worker.state.camera_index, Some(7));
        let _ = std::fs::remove_file(temp);
    }

    #[test]
    fn changing_camera_clears_only_the_previous_camera_recovery_warnings() {
        let temp = std::env::temp_dir().join(format!(
            "deskeye-camera-warning-reset-{}-{}.toml",
            std::process::id(),
            unix_now()
        ));
        let (_command_tx, command_rx) = mpsc::channel();
        let (event_tx, _event_rx) = event_channel();
        let mut current = AppConfig::default();
        current.camera.device_index = Some(3);
        let mut worker = test_worker(
            current.clone(),
            ConfigStore::new(temp.clone()),
            command_rx,
            event_tx,
        );
        worker.state.camera_index = Some(3);
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.state.warnings.camera = Some("old camera failed".into());
        worker.state.warnings.camera_missed_movement = true;
        worker.capture_recovery_warning_active = true;
        worker.state.warnings.activity = Some("activity unavailable".into());
        worker.state.warnings.history = Some("history unavailable".into());
        worker.state.warnings.motion = Some("motion analysis failed".into());

        let mut submitted = current;
        submitted.camera.device_index = Some(4);
        worker.apply_config(43, submitted);

        assert!(worker.state.position.is_none());
        assert!(worker.state.warnings.camera.is_none());
        assert!(!worker.state.warnings.camera_missed_movement);
        assert!(!worker.capture_recovery_warning_active);
        assert_eq!(
            worker.state.warnings.activity.as_deref(),
            Some("activity unavailable")
        );
        assert_eq!(
            worker.state.warnings.history.as_deref(),
            Some("history unavailable")
        );
        assert_eq!(
            worker.state.warnings.motion.as_deref(),
            Some("motion analysis failed")
        );
        let _ = std::fs::remove_file(temp);
    }

    #[test]
    fn camera_recovery_preserves_independent_typed_warnings() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        let unavailable_since = Instant::now();
        worker.capture_unavailable_since = Some(unavailable_since);
        worker.capture_recovery_warning_pending = true;
        worker.set_warning(
            super::super::WarningCategory::Camera,
            Some("camera capture failed: device read error".into()),
        );

        worker.set_capture_available(true, unavailable_since + Duration::from_secs(2), unix_now());
        assert!(worker.state.warnings.camera_missed_movement);
        assert!(worker.state.warnings.camera.is_none());

        worker.set_warning(
            super::super::WarningCategory::Motion,
            Some("motion analysis failed: temporary test error".into()),
        );
        worker.set_warning(
            super::super::WarningCategory::Activity,
            Some("activity detection unavailable: test".into()),
        );
        worker.set_warning(
            super::super::WarningCategory::History,
            Some("history write failed: test".into()),
        );
        worker.apply_activity_sample(Duration::ZERO, Instant::now(), unix_now());
        assert!(worker.state.warnings.camera_missed_movement);
        assert!(worker.state.warnings.activity.is_none());
        assert!(worker.state.warnings.history.is_some());
        assert!(worker.state.warnings.motion.is_some());

        worker.set_capture_available(
            true,
            unavailable_since + Duration::from_secs(10),
            unix_now(),
        );
        assert!(worker.state.warnings.camera_missed_movement);
        assert!(worker.state.warnings.history.is_some());
        assert!(worker.state.warnings.motion.is_some());
    }

    #[test]
    fn manual_position_correction_acknowledges_only_the_recovery_warning() {
        let (_tx, commands) = mpsc::channel();
        let (events, _received) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new("unused.toml".into()),
            commands,
            events,
        );
        worker.state.activity = super::super::ActivityStatus::Active;
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.state.position_since = Some(Instant::now());
        worker.capture_recovery_warning_active = true;
        worker.state.warnings.camera_missed_movement = true;
        worker.state.warnings.activity = Some("activity detection unavailable".into());
        worker.state.warnings.motion = Some("motion analysis failed".into());

        worker.handle_command(RuntimeCommand::FlipPosition);
        assert_eq!(
            worker.state.position,
            Some(crate::domain::DeskPosition::Standing)
        );
        assert!(!worker.state.warnings.camera_missed_movement);
        assert_eq!(
            worker.state.warnings.activity.as_deref(),
            Some("activity detection unavailable")
        );
        assert_eq!(
            worker.state.warnings.motion.as_deref(),
            Some("motion analysis failed")
        );
        assert!(!worker.capture_recovery_warning_active);

        worker.capture_recovery_warning_active = true;
        worker.state.warnings.camera_missed_movement = true;
        worker.handle_command(RuntimeCommand::SetInitialPosition(
            crate::domain::DeskPosition::Sitting,
        ));
        assert_eq!(
            worker.state.position,
            Some(crate::domain::DeskPosition::Sitting)
        );
        assert!(!worker.state.warnings.camera_missed_movement);
        assert!(!worker.capture_recovery_warning_active);

        worker.state.warnings.activity = Some("activity detection unavailable".into());
        worker.handle_command(RuntimeCommand::FlipPosition);
        assert_eq!(
            worker.state.warnings.activity.as_deref(),
            Some("activity detection unavailable")
        );
    }

    #[test]
    fn sitting_threshold_activates_once_and_standing_clears_reminder() {
        let temp = std::env::temp_dir().join(format!(
            "deskeye-reminder-runtime-{}.toml",
            std::process::id()
        ));
        let (_command_tx, command_rx) = mpsc::channel();
        let (event_tx, event_rx) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new(temp),
            command_rx,
            event_tx,
        );
        let now = Instant::now();
        worker.state.camera_connected = true;
        worker.state.position = Some(crate::domain::DeskPosition::Sitting);
        worker.state.position_since = Some(now);
        worker.sitting_reminder_since = Some(now);

        worker.update_sitting_reminder(now + Duration::from_secs(45 * 60));
        let reminder_id = worker.state.sitting_reminder_id;
        assert!(worker.state.sitting_reminder_active);
        assert!(
            std::iter::from_fn(|| event_rx.try_recv().ok()).any(|event| matches!(
                event,
                RuntimeEvent::ReminderNotificationRequested { reminder_id: id, .. }
                    if id == reminder_id
            ))
        );

        worker.update_sitting_reminder(now + Duration::from_secs(45 * 60 + 10));
        assert!(
            !std::iter::from_fn(|| event_rx.try_recv().ok())
                .any(|event| matches!(event, RuntimeEvent::ReminderNotificationRequested { .. }))
        );

        worker.state.position = Some(crate::domain::DeskPosition::Standing);
        worker.update_sitting_reminder(now + Duration::from_secs(45 * 60 + 20));
        assert!(!worker.state.sitting_reminder_active);
        assert_ne!(worker.state.sitting_reminder_id, reminder_id);
        drop(_command_tx);
    }

    #[test]
    fn snooze_command_requires_the_current_reminder_id() {
        let temp = std::env::temp_dir().join(format!(
            "deskeye-reminder-snooze-{}.toml",
            std::process::id()
        ));
        let (command_tx, command_rx) = mpsc::channel();
        let (event_tx, _event_rx) = event_channel();
        let mut worker = test_worker(
            AppConfig::default(),
            ConfigStore::new(temp),
            command_rx,
            event_tx,
        );
        worker.state.sitting_reminder_active = true;
        worker.state.sitting_reminder_id = 42;
        worker.sitting_reminder_id = 42;
        worker.sitting_reminder_since = Some(Instant::now());
        worker.handle_command(RuntimeCommand::SnoozeReminder { reminder_id: 41 });
        assert!(worker.sitting_reminder_snoozed_until.is_none());
        worker.handle_command(RuntimeCommand::SnoozeReminder { reminder_id: 42 });
        assert!(worker.sitting_reminder_snoozed_until.is_some());
        drop(command_tx);
    }
}
