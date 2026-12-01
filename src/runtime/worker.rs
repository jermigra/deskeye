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
    history::HistoryStore,
    osal::{self, activity::ActivitySource, camera::CameraBackend, suspend::SuspendDetector},
};

use super::{
    RuntimeEvent,
    commands::RuntimeCommand,
    events::{RuntimeEventReceiver, RuntimeEventSender, event_channel},
    state::{MonitorState, ObservationSample, append_observation},
};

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
    next_frame_at: Instant,
    next_activity_at: Instant,
    next_reconnect_at: Instant,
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
    activity: io::Result<Box<dyn ActivitySource>>,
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
        let activity = osal::activity_source();
        let history = osal::default_history_path().and_then(|path| {
            HistoryStore::open(path).map_err(|error| io::Error::other(error.to_string()))
        });
        Self::with_sources(
            config,
            store,
            commands,
            events,
            WorkerSources {
                activity,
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
        let activity = match sources.activity {
            Ok(source) => Some(source),
            Err(error) => {
                let _ = events.send(RuntimeEvent::Warning(format!(
                    "activity detection unavailable: {error}"
                )));
                None
            }
        };
        let mut state = MonitorState {
            activity: if activity.is_some() {
                super::ActivityStatus::Active
            } else {
                super::ActivityStatus::Unavailable("activity detection unavailable".into())
            },
            ..MonitorState::default()
        };
        let history = match sources.history {
            Ok(history) => Some(history),
            Err(error) => {
                let _ = events.send(RuntimeEvent::Warning(format!(
                    "statistics history unavailable: {error}"
                )));
                None
            }
        };
        state.capture.configured_fps = config.camera.processing_fps;
        Self {
            config,
            store,
            commands,
            events,
            state,
            camera: None,
            camera_backend: sources.camera,
            detection,
            activity,
            next_frame_at: now,
            next_activity_at: now,
            next_reconnect_at: now,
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
        }
    }

    fn run(mut self) {
        self.publish_state();
        while !self.shutdown {
            self.process_due_activity();
            self.process_due_camera();
            self.update_sitting_reminder(Instant::now());
            self.wait_for_command();
        }
        if let Some(last_input) = self.last_history_input_at
            && self.state.activity == super::ActivityStatus::Active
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
            RuntimeCommand::SelectCamera(index) => self.select_camera(index),
            RuntimeCommand::SetInitialPosition(position) => {
                self.end_history_session(unix_now());
                self.last_history_input_at = Some(unix_now());
                self.state.position = Some(position);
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
                Some(Err(error)) => self.publish_history_error(error.to_string()),
                None => self.publish_history_error("statistics history is unavailable".into()),
            },
            RuntimeCommand::ApplyConfig(config) => self.apply_config(config),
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

    fn select_camera(&mut self, index: i32) {
        if index < 0 {
            self.reject_config("camera device index must be zero or greater".into());
            return;
        }
        let mut config = self.config.clone();
        config.camera.device_index = Some(index);
        self.apply_config(config);
    }

    fn apply_config(&mut self, config: AppConfig) {
        if let Err(message) = config.validate() {
            self.reject_config(message);
            return;
        }
        if let Err(error) = self.store.save(&config) {
            self.reject_config(format!("could not save configuration: {error}"));
            return;
        }
        let camera_changed = config.camera.device_index != self.config.camera.device_index;
        let processing_rate_changed =
            config.camera.processing_fps != self.config.camera.processing_fps;
        self.config = config;
        if self.config.user.sitting_reminder_minutes == 0 {
            self.clear_sitting_reminder();
        }
        self.state.capture.configured_fps = self.config.camera.processing_fps;
        self.detection.set_transition_settings(
            Duration::from_secs(self.config.detection.minimum_motion_duration),
            Duration::from_secs(self.config.detection.stability_duration),
        );
        if camera_changed || processing_rate_changed || self.camera.is_none() {
            self.camera.take();
            self.state.camera_index = self.config.camera.device_index;
            self.state.camera_connected = false;
            if camera_changed {
                self.end_history_session(unix_now());
                self.state.position = None;
                self.state.position_since = None;
                self.state.warning = None;
            }
            self.reset_motion();
            self.next_reconnect_at = Instant::now();
        }
        self.next_frame_at = Instant::now();
        let _ = self.events.send(RuntimeEvent::ConfigurationApplied);
        self.publish_state();
    }

    fn reject_config(&mut self, message: String) {
        let _ = self
            .events
            .send(RuntimeEvent::ConfigurationRejected(message));
    }

    fn start_camera_worker(&mut self) {
        let Some(index) = self.config.camera.device_index else {
            return;
        };
        if self.state.warning.is_some() {
            self.state.capture.reconnects = self.state.capture.reconnects.saturating_add(1);
        }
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
                self.state.camera_index = Some(index);
                self.state.camera_connected = false;
                self.state.warning = Some(format!("could not start camera {index}: {error}"));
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
        if self.state.camera_connected && !capture_status.connected {
            self.end_history_session(unix_now());
        }
        self.state.camera_connected = capture_status.connected;
        self.state.capture.frames_received = capture_status.received_frames;
        self.state.capture.dropped_frame_updates = capture_status.replaced_frames;
        self.state.capture.last_frame_received_at = capture_status.last_received_at;
        self.state.capture.measured_frame_interval = capture_status.measured_interval;
        self.state.capture.frame_dimensions = capture_status.dimensions;
        self.state.capture.last_read_duration = capture_status.last_read_duration;
        if let Some(error) = capture_status.error
            && !capture_status.running
        {
            self.end_history_session(unix_now());
            self.camera.take();
            self.state.camera_connected = false;
            self.state.warning = Some(format!("camera capture failed: {error}"));
            self.next_reconnect_at = now + Duration::from_secs(5);
            self.reset_motion();
            self.publish_state();
            return;
        }
        let Some(frame) = self.camera.as_ref().expect("camera checked").take_latest() else {
            self.next_frame_at = now + Duration::from_millis(50);
            return;
        };
        self.next_frame_at =
            now + Duration::from_secs_f64(1.0 / f64::from(self.config.camera.processing_fps));
        let camera_recovered = clear_camera_warning(&mut self.state.warning);
        if self.state.position.is_none() {
            if camera_recovered {
                self.publish_state();
            }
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
                self.state.warning = Some(format!("motion analysis failed: {error}"));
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
        self.state.latest_motion = Some(evidence);
        if let Some(transition) = observation.transition {
            self.end_history_session(unix_now());
            self.state.position = Some(transition.to);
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
        self.next_activity_at = now + Duration::from_secs(self.config.activity.poll_interval);
        let Some(activity) = self.activity.as_mut() else {
            return;
        };
        match activity.idle_duration() {
            Ok(idle) => {
                let active = idle < Duration::from_secs(self.config.activity.inactivity_timeout);
                self.set_activity_active(active);
                self.sync_history_activity(active, idle, now);
            }
            Err(error) => {
                self.end_history_session(unix_now());
                self.activity = None;
                self.state.activity = super::ActivityStatus::Unavailable(error.to_string());
                self.state.warning = Some(format!("activity detection unavailable: {error}"));
                self.publish_state();
                let _ = self.events.send(RuntimeEvent::Warning(error.to_string()));
            }
        }
    }

    fn set_activity_active(&mut self, active: bool) {
        let was_active = self.state.activity == super::ActivityStatus::Active;
        if active == was_active {
            return;
        }
        if active {
            self.state.activity = super::ActivityStatus::Active;
            self.state.timer_paused = false;
            self.state.position_since = self.state.position.map(|_| Instant::now());
        } else {
            self.clear_sitting_reminder();
            self.state.activity = super::ActivityStatus::Inactive;
            self.state.timer_paused = true;
            self.state.position_since = None;
        }
        self.publish_state();
    }

    fn sync_history_activity(&mut self, active: bool, idle: Duration, now: Instant) {
        let system_now = SystemTime::now();
        if self.suspend_detector.observe(now, system_now) {
            // Stop at the last durable checkpoint rather than counting the gap.
            self.end_history_session(self.last_history_checkpoint);
        }
        let wall_now = system_now
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;

        if !active {
            let last_input = wall_now.saturating_sub(idle.as_secs() as i64);
            self.last_history_input_at = Some(last_input);
            if let Some(history) = &mut self.history
                && let Err(error) = history.trim_after(last_input)
            {
                let _ = self.events.send(RuntimeEvent::Warning(format!(
                    "could not update statistics history: {error}"
                )));
            }
            self.open_history_session = None;
            self.last_history_checkpoint = last_input;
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
                let _ = self.events.send(RuntimeEvent::Warning(format!(
                    "could not save statistics checkpoint: {error}"
                )));
            }
            self.last_history_checkpoint = wall_now;
        }
    }

    fn start_history_session(&mut self, position: crate::domain::DeskPosition, at: i64) {
        if !self.state.camera_connected || self.state.timer_paused {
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
                    let _ = self.events.send(RuntimeEvent::Warning(format!(
                        "could not record statistics: {error}"
                    )));
                }
            }
        }
    }

    fn end_history_session(&mut self, at: i64) {
        if let Some(id) = self.open_history_session.take()
            && let Some(history) = &mut self.history
            && let Err(error) = history.finish_session(id, at)
        {
            let _ = self.events.send(RuntimeEvent::Warning(format!(
                "could not finish statistics interval: {error}"
            )));
        }
    }

    fn publish_history(&self, selected_date: Option<chrono::NaiveDate>) {
        let today = chrono::Local::now().date_naive();
        let Some(history) = &self.history else {
            self.publish_history_error("statistics history is unavailable".into());
            return;
        };
        let loaded = (|| -> rusqlite::Result<_> {
            let dates = history.dates(365)?;
            let summaries = dates
                .iter()
                .map(|date| history.summary(*date))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok((
                history.summary(today)?,
                dates,
                summaries,
                selected_date
                    .map(|date| history.summary(date))
                    .transpose()?,
            ))
        })();
        match loaded {
            Ok((today, dates, summaries, selected)) => {
                let _ = self.events.send(RuntimeEvent::HistoryLoaded {
                    today,
                    dates,
                    summaries,
                    selected,
                    error: None,
                });
            }
            Err(error) => self.publish_history_error(error.to_string()),
        }
    }

    fn publish_history_error(&self, error: String) {
        let _ = self.events.send(RuntimeEvent::HistoryLoaded {
            today: crate::history::DailySummary {
                date: chrono::Local::now().date_naive(),
                ..crate::history::DailySummary::default()
            },
            dates: Vec::new(),
            summaries: Vec::new(),
            selected: None,
            error: Some(error),
        });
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
        let eligible = self.state.camera_connected
            && !self.state.timer_paused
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

fn clear_camera_warning(warning: &mut Option<String>) -> bool {
    if warning.as_deref().is_some_and(|warning| {
        warning.starts_with("camera capture failed:")
            || warning.starts_with("could not start camera ")
    }) {
        *warning = None;
        true
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::osal::{
        camera,
        notifications::{ActionHandler, NotificationAction, Notifier, ReminderNotification},
    };

    fn test_worker(
        config: AppConfig,
        store: ConfigStore,
        commands: Receiver<RuntimeCommand>,
        events: RuntimeEventSender,
    ) -> Worker {
        Worker::with_sources(
            config,
            store,
            commands,
            events,
            WorkerSources {
                activity: Err(io::Error::other("test activity unavailable")),
                history: Err(io::Error::other("test history disabled")),
                camera: Arc::new(NoCamera),
                suspend: Box::new(NoSuspend),
            },
        )
    }

    struct NoCamera;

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
            events.send(RuntimeEvent::Warning(format!("queued warning {index}")));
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
                .warning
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
        assert!(worker.state.warning.is_none());
        assert_eq!(worker.state.capture.reconnects, 1);
        assert_eq!(opens.load(Ordering::SeqCst), 2);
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

        worker.sync_history_activity(true, Duration::ZERO, Instant::now());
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
        worker.apply_config(invalid);
        assert_eq!(worker.config.camera.processing_fps, 2);
        assert!(!temp.exists());
        drop(command_tx);
    }

    #[test]
    fn recovered_camera_clears_camera_warning_only() {
        let mut warning =
            Some("camera capture failed: camera 10 did not return a frame".to_owned());
        assert!(clear_camera_warning(&mut warning));
        assert_eq!(warning, None);

        let mut warning = Some("activity detection unavailable: disconnected".to_owned());
        assert!(!clear_camera_warning(&mut warning));
        assert_eq!(
            warning.as_deref(),
            Some("activity detection unavailable: disconnected")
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
