use std::{
    io,
    sync::Arc,
    sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use crate::{
    config::{AppConfig, ConfigStore},
    detection::DetectionSession,
    domain::MotionStatus,
    history::{HistoryStore, StandingGoalAchievement},
    osal::{self, camera::CameraBackend, suspend::SuspendDetector},
};

use super::{
    RuntimeEvent,
    activity::{ActivityFailure, ActivityMonitor, ActivityPoll, ActivitySourceFactory},
    capture::{
        CAMERA_NO_FRAME_TIMEOUT, CAMERA_STALE_WARNING, CaptureSupervisor, capture_has_timed_out,
        capture_loss_unix_time,
    },
    channel::RuntimeEventSender,
    commands::RuntimeCommand,
    recording::HistoryRecorder,
    reminder::SittingReminder,
    state::{MonitorState, ObservationSample, append_observation},
};

#[cfg(test)]
use super::{activity::ACTIVITY_RETRY_MAX, channel::event_channel};

const ACTIVITY_PENDING: &str = "waiting for a successful activity check";

pub(super) struct Worker {
    config: AppConfig,
    store: ConfigStore,
    commands: Receiver<RuntimeCommand>,
    events: RuntimeEventSender,
    state: MonitorState,
    capture: CaptureSupervisor,
    detection: DetectionSession,
    activity: ActivityMonitor,
    next_goal_check_at: Instant,
    history: HistoryRecorder,
    shutdown: bool,
    sitting_reminder: SittingReminder,
}

/// Selected backends and storage are supplied once, keeping desktop services
/// out of monitor tests and concrete backend choices out of monitor behavior.
struct WorkerSources {
    activity_factory: ActivitySourceFactory,
    history: io::Result<HistoryStore>,
    camera: Arc<dyn CameraBackend>,
    suspend: Box<dyn SuspendDetector>,
}

impl Worker {
    pub(super) fn new(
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
        let mut activity = ActivityMonitor::new(sources.activity_factory, now);
        let activity_error = activity.connect().err();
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
            capture: CaptureSupervisor::new(sources.camera, now),
            detection,
            activity,
            next_goal_check_at: now,
            history: HistoryRecorder::new(history, sources.suspend),
            shutdown: false,
            sitting_reminder: SittingReminder::default(),
        };
        if let Some(error) = activity_error {
            worker.handle_activity_failure(error, now, unix_now());
        } else {
            worker.update_timer_pause(now);
        }
        worker
    }

    pub(super) fn run(mut self) {
        self.publish_state();
        while !self.shutdown {
            self.process_due_goal_check();
            self.process_due_activity();
            self.process_due_camera();
            self.update_sitting_reminder(Instant::now());
            self.wait_for_command();
        }
        if let Some(last_input) = self.history.last_input()
            && self.activity_is_eligible()
        {
            let _ = self.history.trim_after(last_input);
        } else {
            self.end_history_session(unix_now());
        }
        let _ = self.events.send(RuntimeEvent::Stopped);
    }

    fn wait_for_command(&mut self) {
        let now = Instant::now();
        let mut deadline = self.activity.deadline();
        deadline = deadline.min(self.next_goal_check_at);
        if self.state.camera_index.is_some() {
            deadline = deadline.min(if self.capture.worker.is_some() {
                self.capture.next_frame_at
            } else {
                self.capture.next_reconnect_at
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
                let (devices, error) = match self.capture.backend.available_devices() {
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
                self.history.set_last_input(unix_now());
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
                    self.history.set_last_input(unix_now());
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
            RuntimeCommand::ClearHistory => match self.history.clear() {
                Some(Ok(())) => {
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
                self.sitting_reminder.snooze(
                    reminder_id,
                    self.state.sitting_reminder_active,
                    self.config.user.sitting_reminder_snooze_minutes,
                    Instant::now(),
                );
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
        if camera_changed || processing_rate_changed || self.capture.worker.is_none() {
            let now = Instant::now();
            let was_available = self.state.camera_connected;
            if camera_changed {
                self.end_history_session(unix_now());
                self.state.position = None;
                self.state.position_since = None;
                self.state.paused_position_elapsed = None;
                self.set_warning(super::WarningCategory::Camera, None);
                self.set_camera_missed_movement(false);
                self.capture.recovery_warning_active = false;
                self.capture.recovery_warning_pending = false;
                self.capture.unavailable_since = None;
                self.capture.stale_reported = false;
            } else if was_available {
                self.capture.recovery_warning_pending = true;
            }
            self.set_capture_available(false, now, unix_now());
            if camera_changed {
                self.capture.recovery_warning_pending = false;
            }
            self.capture.started_at = None;
            // Dropping the worker joins its thread; a stuck OpenCV read can
            // therefore block reconfiguration here despite the watchdog.
            self.capture.worker.take();
            self.state.camera_index = self.config.camera.device_index;
            if self.config.camera.device_index.is_none() {
                self.capture.unavailable_since = None;
            }
            self.update_timer_pause(now);
            self.reset_motion();
            self.capture.next_reconnect_at = now;
        }
        self.capture.next_frame_at = Instant::now();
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
        self.capture.started_at = Some(started_at);
        self.set_capture_available(false, started_at, unix_now());
        match self.capture.start(index, self.config.camera.processing_fps) {
            Ok(()) => {
                self.state.camera_index = Some(index);
                self.state.camera_connected = false;
                self.capture.next_frame_at = Instant::now() + Duration::from_millis(50);
                self.publish_state();
            }
            Err(error) => {
                self.capture.worker = None;
                self.capture.started_at = None;
                self.capture.recovery_warning_pending = true;
                self.state.camera_index = Some(index);
                self.state.camera_connected = false;
                self.set_warning(
                    super::WarningCategory::Camera,
                    Some(format!("could not start camera {index}: {error}")),
                );
                self.capture.next_reconnect_at = Instant::now() + Duration::from_secs(5);
                self.publish_state();
            }
        }
    }

    fn process_due_camera(&mut self) {
        if self.config.camera.device_index.is_none() {
            return;
        }
        let now = Instant::now();
        if self.capture.worker.is_none() {
            if now >= self.capture.next_reconnect_at {
                self.start_camera_worker();
            }
            return;
        }
        if now < self.capture.next_frame_at {
            return;
        }
        let capture_status = self.capture.status().expect("camera checked");
        self.state.capture.frames_received = capture_status.received_frames;
        self.state.capture.dropped_frame_updates = capture_status.replaced_frames;
        self.state.capture.last_frame_received_at = capture_status.last_received_at;
        self.state.capture.measured_frame_interval = capture_status.measured_interval;
        self.state.capture.frame_dimensions = capture_status.dimensions;
        self.state.capture.last_read_duration = capture_status.last_read_duration;
        if let Some(error) = capture_status.error
            && !capture_status.running
        {
            self.capture.started_at = None;
            self.capture.recovery_warning_pending = true;
            let unavailable_at = capture_status
                .last_received_at
                .filter(|received_at| {
                    now.saturating_duration_since(*received_at) >= CAMERA_NO_FRAME_TIMEOUT
                })
                .unwrap_or(now);
            self.capture.unavailable_since.get_or_insert(unavailable_at);
            self.set_capture_available(
                false,
                now,
                capture_loss_unix_time(now, capture_status.last_received_at),
            );
            self.capture.worker.take();
            self.state.camera_connected = false;
            self.set_warning(
                super::WarningCategory::Camera,
                Some(format!("camera capture failed: {error}")),
            );
            self.capture.next_reconnect_at = now + Duration::from_secs(5);
            self.reset_motion();
            self.publish_state();
            return;
        }
        let capture_started_at = self.capture.started_at.unwrap_or(now);
        let capture_stale =
            capture_has_timed_out(capture_started_at, capture_status.last_received_at, now);
        let stale_warning_new = capture_stale && !self.capture.stale_reported;
        if capture_stale {
            self.capture.recovery_warning_pending = true;
            if stale_warning_new {
                self.capture.stale_reported = true;
                self.set_warning(
                    super::WarningCategory::Camera,
                    Some(CAMERA_STALE_WARNING.into()),
                );
            }
        } else if capture_status.last_received_at.is_some() {
            self.capture.stale_reported = false;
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
            self.capture.unavailable_since.get_or_insert(unavailable_at);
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
            self.capture.next_frame_at = now + Duration::from_millis(50);
            return;
        }
        let Some(frame) = self.capture.take_latest() else {
            self.capture.next_frame_at = now + Duration::from_millis(50);
            return;
        };
        self.capture.next_frame_at =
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
                    .capture
                    .last_processed_frame_at
                    .map(|previous| frame.received_at.saturating_duration_since(previous));
                self.capture.last_processed_frame_at = Some(frame.received_at);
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
        match self.activity.poll(
            Instant::now(),
            Duration::from_secs(self.config.activity.poll_interval),
        ) {
            ActivityPoll::NotDue | ActivityPoll::Reconnected | ActivityPoll::RetryScheduled => {}
            ActivityPoll::Sample {
                idle,
                at,
                wall_unix,
            } => {
                self.apply_activity_sample(idle, at, wall_unix);
            }
            ActivityPoll::Failed(failure) => self.apply_activity_failure(failure),
        }
    }

    fn apply_activity_sample(&mut self, idle: Duration, at: Instant, wall_unix: i64) {
        self.activity.record_success(at, wall_unix);
        let active = idle < Duration::from_secs(self.config.activity.inactivity_timeout);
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
        let capture_paused = self.capture.unavailable_since.is_some();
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
                self.capture.unavailable_since.unwrap_or(now)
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
        let failure = self.activity.fail(error, failed_at, failed_wall);
        self.apply_activity_failure(failure);
    }

    fn apply_activity_failure(&mut self, failure: ActivityFailure) {
        let ActivityFailure {
            error,
            cutoff,
            report,
            ..
        } = failure;
        let changed = self.transition_activity_status(
            super::ActivityStatus::Unavailable(error.to_string()),
            cutoff.monotonic,
        );
        if self.history.session_id().is_some() {
            self.end_history_session(cutoff.wall_unix);
            self.history.set_last_checkpoint(cutoff.wall_unix);
        }
        if report {
            let message = format!("activity detection unavailable: {error}");
            self.set_warning(super::WarningCategory::Activity, Some(message));
        }
        if changed || report {
            self.publish_state();
        }
    }

    fn start_sitting_reminder_countdown(&mut self, at: Instant) {
        self.sitting_reminder.start_countdown(
            at,
            self.state.camera_connected,
            self.state.position,
            self.config.user.sitting_reminder_minutes,
        );
    }

    fn set_capture_available(&mut self, available: bool, now: Instant, history_end: i64) {
        if self.state.camera_connected == available {
            if !available {
                self.capture.unavailable_since.get_or_insert(now);
            }
            if self.update_timer_pause(now) {
                self.publish_state();
            }
            return;
        }

        if available {
            if let Some(unavailable_since) = self.capture.unavailable_since.take() {
                let unavailable_for = now.saturating_duration_since(unavailable_since);
                self.sitting_reminder.pause_for(unavailable_for);
            }
            self.state.camera_connected = true;
            if self.capture.recovery_warning_pending {
                self.capture.recovery_warning_active = true;
                self.set_camera_missed_movement(true);
                self.capture.recovery_warning_pending = false;
            }
            self.set_warning(super::WarningCategory::Camera, None);
            self.update_timer_pause(now);
            if let Some(position) = self.state.position {
                self.start_history_session(position, unix_now());
            }
        } else {
            if self.state.camera_connected {
                self.capture.recovery_warning_pending = true;
            }
            self.end_history_session(history_end);
            self.state.camera_connected = false;
            self.capture.unavailable_since.get_or_insert(now);
            self.update_timer_pause(now);
        }
        self.publish_state();
    }

    fn acknowledge_capture_recovery_warning(&mut self) {
        if !self.capture.recovery_warning_active {
            return;
        }
        self.capture.recovery_warning_active = false;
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
        if self.history.observe_suspend(now, system_now) {
            // Stop at the last durable checkpoint rather than counting the gap.
            self.end_history_session(self.history.last_checkpoint());
        }
        if !self.activity_is_eligible() {
            let last_input = wall_now.saturating_sub(idle.as_secs() as i64);
            self.history.set_last_input(last_input);
            if let Err(error) = self.history.trim_after(last_input) {
                self.set_warning(
                    super::WarningCategory::History,
                    Some(format!("could not update statistics history: {error}")),
                );
            }
            self.check_standing_goal();
            return;
        }
        self.history
            .set_last_input(wall_now.saturating_sub(idle.as_secs() as i64));

        if self.history.session_id().is_none()
            && let Some(position) = self.state.position
            && self.state.camera_connected
        {
            self.start_history_session(position, wall_now);
        }
        if self.history.session_id().is_some()
            && wall_now.saturating_sub(self.history.last_checkpoint()) >= 5
            && let Err(error) = self.history.checkpoint(wall_now)
        {
            self.set_warning(
                super::WarningCategory::History,
                Some(format!("could not save statistics checkpoint: {error}")),
            );
        }
        self.check_standing_goal();
    }

    fn process_due_goal_check(&mut self) {
        let now = Instant::now();
        if now < self.next_goal_check_at {
            return;
        }
        if self.history.observe_suspend(now, SystemTime::now()) {
            self.end_history_session(self.history.last_checkpoint());
        }
        let standing_session_open = self.config.user.daily_standing_goal_minutes > 0
            && self.activity_is_eligible()
            && self.state.camera_connected
            && self.state.position == Some(crate::domain::DeskPosition::Standing)
            && self.history.session_id().is_some();
        self.next_goal_check_at = now
            + if standing_session_open {
                Duration::from_secs(1)
            } else {
                Duration::from_secs(15)
            };
        let wall_now = unix_now();
        if standing_session_open {
            match self.history.checkpoint(wall_now) {
                Ok(()) => {}
                Err(error) => self.set_warning(
                    super::WarningCategory::History,
                    Some(format!("could not save statistics checkpoint: {error}")),
                ),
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
        let result = match self.history.store_mut() {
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
        match self.history.start_session(position, at) {
            Ok(()) => {}
            Err(error) => {
                self.set_warning(
                    super::WarningCategory::History,
                    Some(format!("could not record statistics: {error}")),
                );
            }
        }
    }

    fn end_history_session(&mut self, at: i64) {
        if let Err(error) = self.history.finish_session(at) {
            self.set_warning(
                super::WarningCategory::History,
                Some(format!("could not finish statistics interval: {error}")),
            );
        }
    }

    fn publish_history(&mut self, selected_date: Option<chrono::NaiveDate>) {
        let today = chrono::Local::now().date_naive();
        let Some(history) = self.history.store() else {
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
        self.capture.last_processed_frame_at = None;
    }

    fn clear_sitting_reminder(&mut self) -> bool {
        self.sitting_reminder.clear(&mut self.state)
    }

    fn update_sitting_reminder(&mut self, now: Instant) {
        let update = self.sitting_reminder.update(
            &mut self.state,
            now,
            self.capture.unavailable_since.is_some(),
            self.config.user.sitting_reminder_minutes,
            self.config.user.sitting_reminder_snooze_minutes,
        );
        if let Some((reminder_id, snooze_minutes)) = update.notification {
            let _ = self
                .events
                .send(RuntimeEvent::ReminderNotificationRequested {
                    reminder_id,
                    snooze_minutes,
                });
        }
        if update.state_changed {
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

#[cfg(test)]
#[path = "worker/tests.rs"]
mod tests;
