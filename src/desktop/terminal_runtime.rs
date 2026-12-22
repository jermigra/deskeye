//! Desktop owner: monitor and notifications outlive the terminal presentation.

use std::{
    cell::RefCell,
    collections::HashMap,
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, TryRecvError},
    },
    thread,
    time::{Duration, Instant},
};

use gtk4::{gio, glib, prelude::*};

use crate::{
    config::{AppConfig, ConfigStore},
    monitor::{
        CameraDiscovery, MonitorService, MonitorState, RuntimeEvent, commands::RuntimeCommand,
    },
    notifications,
    ui::Page,
};

use super::{
    protocol::{FromUi, HostConnection, ToUi},
    terminal_window::{TerminalWindow, WindowAction},
    tray::{TrayAction, TrayController, TrayStatus},
};

use super::icons::APPLICATION_ID;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
const UI_START_TIMEOUT: Duration = Duration::from_secs(12);

type ActiveRuntime = Rc<RefCell<Option<Rc<RefCell<DesktopRuntime>>>>>;

pub(crate) fn run(store: ConfigStore) -> io::Result<()> {
    // Match the desktop entry on X11 as well as the Wayland application ID.
    glib::set_prgname(Some(APPLICATION_ID));
    let application = gtk4::Application::new(
        Some(APPLICATION_ID),
        gio::ApplicationFlags::HANDLES_COMMAND_LINE,
    );
    let active: ActiveRuntime = Rc::new(RefCell::new(None));
    let for_activate = Rc::clone(&active);
    let active_path = absolute_path(store.path(), &std::env::current_dir()?);
    let default_path = crate::config::default_config_path()?;
    application.connect_activate(move |application| {
        if let Some(runtime) = for_activate.borrow().as_ref() {
            runtime.borrow_mut().reopen();
            return;
        }
        let result = crate::config::load(store.path())
            .and_then(|config| DesktopRuntime::start(application, config, store.clone()));
        match result {
            Ok(runtime) => *for_activate.borrow_mut() = Some(runtime),
            Err(error) => startup_error(
                application,
                &format!(
                    "Could not start DeskEye using {}: {error}",
                    store.path().display()
                ),
            ),
        }
    });
    application.connect_command_line(
        move |application, command_line| match requested_config_path(
            &command_line.arguments(),
            command_line.cwd().as_deref(),
            &default_path,
        ) {
            Ok(path) if path == active_path => {
                application.activate();
                glib::ExitCode::SUCCESS
            }
            Ok(path) => {
                let dialog = gtk4::MessageDialog::builder()
                    .application(application)
                    .message_type(gtk4::MessageType::Warning)
                    .buttons(gtk4::ButtonsType::Close)
                    .text("DeskEye is already running with a different configuration")
                    .secondary_text(format!(
                        "Running: {}\nRequested: {}",
                        active_path.display(),
                        path.display()
                    ))
                    .build();
                dialog.connect_response(|dialog, _| dialog.close());
                dialog.present();
                glib::ExitCode::FAILURE
            }
            Err(message) => {
                startup_error(application, &message);
                glib::ExitCode::FAILURE
            }
        },
    );
    if application.run() == glib::ExitCode::SUCCESS {
        Ok(())
    } else {
        Err(io::Error::other("DeskEye desktop activation failed"))
    }
}

struct ShutdownResources {
    monitor: Option<MonitorService>,
    tray: Option<TrayController>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ConfigRequest {
    generation: u64,
    client_id: u64,
}

#[derive(Default)]
struct ConfigRequests {
    next: u64,
    pending: HashMap<u64, ConfigRequest>,
}

impl ConfigRequests {
    fn register(&mut self, generation: u64, client_id: u64) -> io::Result<u64> {
        if self.pending.len() >= 64 {
            return Err(io::Error::other(
                "Too many settings requests are still pending",
            ));
        }
        self.next = self
            .next
            .checked_add(1)
            .ok_or_else(|| io::Error::other("Settings request IDs exhausted; restart DeskEye"))?;
        self.pending.insert(
            self.next,
            ConfigRequest {
                generation,
                client_id,
            },
        );
        Ok(self.next)
    }
    fn complete(&mut self, id: u64) -> Option<ConfigRequest> {
        self.pending.remove(&id)
    }
}

/// A ready helper always owns a connection; only starting helpers have a
/// startup deadline. Dropping a session closes its IPC workers automatically.
#[derive(Default)]
enum Controls {
    #[default]
    Offline,
    Starting {
        connection: HostConnection,
        since: Instant,
    },
    Ready(HostConnection),
}

impl Controls {
    fn connection(&self) -> Option<&HostConnection> {
        match self {
            Self::Offline => None,
            Self::Starting { connection, .. } | Self::Ready(connection) => Some(connection),
        }
    }

    fn is_ready(&self) -> bool {
        matches!(self, Self::Ready(_))
    }

    fn close(&mut self) {
        if let Some(connection) = self.connection() {
            connection.shutdown();
        }
        *self = Self::Offline;
    }

    fn mark_ready(&mut self) -> bool {
        match std::mem::take(self) {
            Self::Starting { connection, .. } => {
                *self = Self::Ready(connection);
                true
            }
            other => {
                *self = other;
                false
            }
        }
    }

    fn expired(&self, now: Instant) -> bool {
        matches!(self, Self::Starting { since, .. }
            if now.saturating_duration_since(*since) >= UI_START_TIMEOUT)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum QuitRequest {
    #[default]
    Idle,
    AwaitingUi(Instant),
    Pending,
}

impl QuitRequest {
    fn expired(self, now: Instant) -> bool {
        matches!(self, Self::AwaitingUi(since)
            if now.saturating_duration_since(since) >= SHUTDOWN_TIMEOUT)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ActiveDialog {
    #[default]
    None,
    CorrectPosition,
    ForcedQuit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TrayAvailability {
    Starting,
    Available,
    Unavailable(String),
}

impl TrayAvailability {
    fn warning(&self) -> Option<&str> {
        match self {
            Self::Unavailable(message) => Some(message),
            Self::Starting | Self::Available => None,
        }
    }
}

enum Lifecycle {
    Running(mpsc::Sender<ShutdownResources>),
    ShuttingDown,
}

struct DesktopRuntime {
    application: gtk4::Application,
    hold: Option<gio::ApplicationHoldGuard>,
    window: TerminalWindow,
    executable: PathBuf,
    monitor: Option<MonitorService>,
    config: AppConfig,
    state: MonitorState,
    cameras: CameraDiscovery,
    controls: Controls,
    generation: u64,
    page: Page,
    requests: ConfigRequests,
    tray: Option<TrayController>,
    tray_availability: TrayAvailability,
    notification_warning: Option<String>,
    monitor_warning: Option<String>,
    last_tray_status: Option<TrayStatus>,
    actions: Receiver<WindowAction>,
    sender: mpsc::Sender<WindowAction>,
    tray_actions: Receiver<TrayAction>,
    quit: QuitRequest,
    dialog: ActiveDialog,
    lifecycle: Lifecycle,
    stopped: Receiver<()>,
}

impl DesktopRuntime {
    fn start(
        application: &gtk4::Application,
        config: AppConfig,
        store: ConfigStore,
    ) -> io::Result<Rc<RefCell<Self>>> {
        let executable = std::env::current_exe()?;
        // Create the shutdown coordinator before acquiring native resources.
        let (shutdown, stopped) = shutdown_coordinator()?;
        let monitor = MonitorService::start(config.clone(), store)?;
        let (sender, actions) = mpsc::channel();
        let (tray_sender, tray_actions) = mpsc::channel();
        let window = TerminalWindow::build(application, sender.clone());
        let (tray, tray_availability) = match TrayController::spawn(tray_sender) {
            Ok(tray) => (Some(tray), TrayAvailability::Starting),
            Err(error) => (
                None,
                TrayAvailability::Unavailable(format!(
                    "Panel indicator unavailable: {error}. Reopen DeskEye from Applications."
                )),
            ),
        };
        let runtime = Rc::new(RefCell::new(Self {
            application: application.clone(),
            hold: Some(application.hold()),
            window,
            executable,
            monitor: Some(monitor),
            config,
            state: MonitorState::default(),
            cameras: CameraDiscovery {
                devices: Vec::new(),
                error: None,
            },
            controls: Controls::Offline,
            generation: 0,
            page: Page::Dashboard,
            requests: ConfigRequests::default(),
            tray,
            tray_availability,
            notification_warning: None,
            monitor_warning: None,
            last_tray_status: None,
            actions,
            sender,
            tray_actions,
            quit: QuitRequest::Idle,
            dialog: ActiveDialog::None,
            lifecycle: Lifecycle::Running(shutdown),
            stopped,
        }));
        {
            let mut active = runtime.borrow_mut();
            active.send_monitor(RuntimeCommand::DiscoverCameras);
            active.open_page(Page::Dashboard);
        }
        let weak = Rc::downgrade(&runtime);
        glib::timeout_add_local(POLL_INTERVAL, move || {
            let Some(runtime) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if runtime.borrow_mut().pulse() {
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        Ok(runtime)
    }

    fn open_page(&mut self, page: Page) {
        if self.is_shutting_down() {
            return;
        }
        self.page = page;
        if self.controls.connection().is_none() {
            self.generation = self.generation.saturating_add(1);
            match self.window.start_helper(&self.executable, self.generation) {
                Ok(connection) => {
                    self.controls = Controls::Starting {
                        connection,
                        since: Instant::now(),
                    };
                    self.window.notice(None, false);
                }
                Err(error) => self.client_failed(format!("Could not open controls: {error}")),
            }
        } else if self.controls.is_ready() {
            self.send_ui(ToUi::OpenPage(page));
        }
        self.window.present();
    }

    fn reopen(&mut self) {
        if self.is_shutting_down() {
            return;
        }
        if self.controls.connection().is_none() {
            self.open_page(self.page);
        } else {
            self.window.present();
        }
    }

    fn send_ui(&mut self, message: ToUi) {
        let error = self
            .controls
            .connection()
            .and_then(|connection| connection.send(message).err());
        if let Some(error) = error {
            self.client_failed(format!("Controls disconnected: {error}"));
        }
    }

    fn client_failed(&mut self, message: String) {
        self.controls.close();
        self.quit = QuitRequest::Idle;
        self.window.notice(
            Some(&format!(
                "{message}. Monitoring continues. Unsaved edits in the controls may have been lost."
            )),
            true,
        );
        self.last_tray_status = None;
    }

    fn pulse(&mut self) -> bool {
        for _ in 0..64 {
            let Ok(action) = self.actions.try_recv() else {
                break;
            };
            self.window_action(action);
        }
        for _ in 0..64 {
            let Ok(action) = self.tray_actions.try_recv() else {
                break;
            };
            match action {
                TrayAction::OpenPage(Page::Dashboard) => self.reopen(),
                TrayAction::OpenPage(page) => self.open_page(page),
                TrayAction::CorrectPosition
                    if self.state.position.is_some() && self.dialog == ActiveDialog::None =>
                {
                    self.dialog = ActiveDialog::CorrectPosition;
                    self.window.confirm_correction(self.sender.clone());
                }
                TrayAction::CorrectPosition => {}
                TrayAction::Quit => self.request_quit(),
                TrayAction::TrayAvailable => {
                    self.tray_availability = TrayAvailability::Available;
                    self.refresh_warning();
                }
                TrayAction::TrayUnavailable => {
                    let newly_missing = !matches!(
                        &self.tray_availability,
                        TrayAvailability::Unavailable(_)
                    );
                    self.tray_availability = TrayAvailability::Unavailable(
                        "Panel indicator unavailable. Use Applications to reopen DeskEye.".into(),
                    );
                    self.refresh_warning();
                    if newly_missing {
                        self.window.present();
                    }
                }
            }
        }
        for _ in 0..64 {
            let result = self.controls.connection().map(HostConnection::try_recv);
            match result {
                Some(Ok(message)) => self.process_ui_message(message),
                Some(Err(TryRecvError::Disconnected)) => {
                    self.client_failed("The controls stopped unexpectedly".into());
                    break;
                }
                _ => break,
            }
        }
        for _ in 0..64 {
            let result = self.monitor.as_ref().map(MonitorService::try_recv);
            match result {
                Some(Ok(event)) => self.runtime_event(event),
                Some(Err(TryRecvError::Disconnected)) => {
                    if !self.is_shutting_down() && self.monitor_warning.is_none() {
                        self.monitor_warning = Some(
                            "The monitor stopped. Quit and relaunch DeskEye to recover.".into(),
                        );
                        self.send_ui(ToUi::Event(RuntimeEvent::Stopped));
                        self.refresh_warning();
                    }
                    break;
                }
                _ => break,
            }
        }
        if self.controls.expired(Instant::now()) {
            self.client_failed("The controls did not start in time".into());
        }
        if self.quit.expired(Instant::now()) && self.dialog == ActiveDialog::None {
            self.quit = QuitRequest::Pending;
            self.dialog = ActiveDialog::ForcedQuit;
            self.window.confirm_forced_quit(self.sender.clone());
        }
        if self.is_shutting_down() {
            match self.stopped.try_recv() {
                Ok(()) | Err(TryRecvError::Disconnected) => {
                    self.hold.take();
                    self.application.quit();
                    return false;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        self.update_tray();
        true
    }

    fn process_ui_message(&mut self, message: FromUi) {
        if self.is_shutting_down() {
            return;
        }
        match message {
            FromUi::Ready if self.controls.mark_ready() => {
                self.window.notice(None, false);
                self.send_ui(ToUi::Initialize {
                    config: self.config.clone(),
                    state: Box::new(self.state.clone()),
                    cameras: self.cameras.clone(),
                });
                self.send_ui(ToUi::OpenPage(self.page));
                self.refresh_warning();
            }
            FromUi::Ready => {}
            FromUi::Command(RuntimeCommand::Shutdown) => self.request_quit(),
            FromUi::Command(RuntimeCommand::ApplyConfig { request_id, config }) => {
                match config
                    .validate()
                    .map_err(io::Error::other)
                    .and_then(|_| self.requests.register(self.generation, request_id))
                {
                    Ok(host_id) => {
                        if !self.send_monitor(RuntimeCommand::ApplyConfig {
                            request_id: host_id,
                            config: config.clone(),
                        }) {
                            self.requests.complete(host_id);
                            self.send_ui(ToUi::Event(RuntimeEvent::ConfigurationRejected {
                                request_id,
                                config,
                                message: "The monitor is unavailable".into(),
                            }));
                        }
                    }
                    Err(error) => self.send_ui(ToUi::Event(RuntimeEvent::ConfigurationRejected {
                        request_id,
                        config,
                        message: error.to_string(),
                    })),
                }
            }
            FromUi::Command(command) => {
                self.send_monitor(command);
            }
            FromUi::Hide => self.window.window.set_visible(false),
            FromUi::Quit => self.begin_shutdown(),
            FromUi::QuitPending => self.quit = QuitRequest::Pending,
            FromUi::CancelQuit => self.quit = QuitRequest::Idle,
        }
    }

    fn send_monitor(&mut self, command: RuntimeCommand) -> bool {
        if self
            .monitor
            .as_ref()
            .is_some_and(|monitor| monitor.send(command).is_ok())
        {
            return true;
        }
        self.monitor_warning =
            Some("The monitor is unavailable. Quit and relaunch DeskEye.".into());
        self.refresh_warning();
        false
    }

    fn runtime_event(&mut self, mut event: RuntimeEvent) {
        match &mut event {
            RuntimeEvent::StateChanged(state) => self.state = *state.clone(),
            RuntimeEvent::CamerasDiscovered(cameras) => self.cameras = cameras.clone(),
            RuntimeEvent::WarningChanged { category, message } => {
                self.state.warnings.set(*category, message.clone())
            }
            RuntimeEvent::ConfigurationApplied { request_id, config } => {
                self.config = config.clone();
                match self.requests.complete(*request_id) {
                    Some(request) if request.generation == self.generation => {
                        *request_id = request.client_id
                    }
                    _ => {
                        if self.controls.is_ready() {
                            self.send_ui(ToUi::Configuration(config.clone()));
                        }
                        return;
                    }
                }
            }
            RuntimeEvent::ConfigurationRejected { request_id, .. } => {
                match self.requests.complete(*request_id) {
                    Some(request) if request.generation == self.generation => {
                        *request_id = request.client_id
                    }
                    _ => return,
                }
            }
            RuntimeEvent::ReminderNotificationRequested {
                reminder_id,
                snooze_minutes,
            } => {
                self.notification_warning = None;
                if let Some(monitor) = &self.monitor {
                    let errors = self.sender.clone();
                    if let Err(error) = notifications::show_sitting_reminder(
                        monitor.command_sender(),
                        *reminder_id,
                        *snooze_minutes,
                        Box::new(move |error| {
                            let _ =
                                errors.send(WindowAction::NotificationFailed(error.to_string()));
                        }),
                    ) {
                        self.notification_warning =
                            Some(format!("Could not deliver sitting reminder: {error}"));
                    }
                }
                self.refresh_warning();
                return; // The child must never deliver a duplicate notification.
            }
            RuntimeEvent::Stopped if !self.is_shutting_down() => {
                self.monitor_warning =
                    Some("The monitor stopped. Quit and relaunch DeskEye.".into());
                self.refresh_warning();
            }
            _ => {}
        }
        if self.controls.is_ready() {
            self.send_ui(ToUi::Event(event));
        }
    }

    fn window_action(&mut self, action: WindowAction) {
        match action {
            WindowAction::Quit => self.request_quit(),
            WindowAction::ForceQuit if self.dialog == ActiveDialog::ForcedQuit => {
                self.dialog = ActiveDialog::None;
                self.begin_shutdown();
            }
            WindowAction::CancelQuit if self.dialog == ActiveDialog::ForcedQuit => {
                self.dialog = ActiveDialog::None;
                self.quit = QuitRequest::Idle;
            }
            WindowAction::Restart => {
                if self.controls.connection().is_none() {
                    self.open_page(self.page);
                }
            }
            WindowAction::Exited { generation, status }
                if generation == self.generation && !self.is_shutting_down() =>
            {
                self.client_failed(format!("The controls exited (status {status})"));
            }
            WindowAction::SpawnFailed {
                generation,
                message,
            } if generation == self.generation && !self.is_shutting_down() => {
                self.client_failed(format!("Could not start controls: {message}"));
            }
            WindowAction::NotificationFailed(message) => {
                self.notification_warning =
                    Some(format!("Sitting reminder notification failed: {message}"));
                self.refresh_warning();
            }
            WindowAction::CorrectPosition if self.dialog == ActiveDialog::CorrectPosition => {
                self.dialog = ActiveDialog::None;
                if self.state.position.is_some() {
                    self.send_monitor(RuntimeCommand::FlipPosition);
                }
            }
            WindowAction::CancelCorrection if self.dialog == ActiveDialog::CorrectPosition => {
                self.dialog = ActiveDialog::None;
            }
            _ => {}
        }
    }

    fn request_quit(&mut self) {
        if self.is_shutting_down() || self.dialog != ActiveDialog::None {
            return;
        }
        if self.controls.is_ready() {
            if self.quit != QuitRequest::Idle {
                self.dialog = ActiveDialog::ForcedQuit;
                self.window.confirm_forced_quit(self.sender.clone());
            } else {
                self.quit = QuitRequest::AwaitingUi(Instant::now());
                self.send_ui(ToUi::RequestQuit);
            }
            self.window.present();
        } else {
            self.begin_shutdown();
        }
    }

    fn refresh_warning(&mut self) {
        let messages: Vec<&str> = [
            self.monitor_warning.as_deref(),
            self.notification_warning.as_deref(),
            self.tray_availability.warning(),
        ]
        .into_iter()
        .flatten()
        .collect();
        let warning = (!messages.is_empty()).then(|| messages.join(" · "));
        if self.controls.is_ready() {
            self.send_ui(ToUi::Warning(warning));
        }
    }

    fn update_tray(&mut self) {
        let mut status = TrayStatus::from_state(&self.state, Instant::now());
        status.warning |= self.monitor_warning.is_some()
            || self.notification_warning.is_some()
            || self.controls.connection().is_none();
        if self.last_tray_status != Some(status) {
            if let Some(tray) = &self.tray
                && !tray.update(status)
            {
                return; // Retry the latest status on the next pulse, even if unchanged.
            }
            self.last_tray_status = Some(status);
        }
    }

    fn begin_shutdown(&mut self) {
        let lifecycle = std::mem::replace(&mut self.lifecycle, Lifecycle::ShuttingDown);
        let Lifecycle::Running(shutdown) = lifecycle else {
            return;
        };
        self.window.window.set_visible(false);
        self.controls.close();
        if let Some(monitor) = &self.monitor {
            let _ = monitor.send(RuntimeCommand::Shutdown);
        }
        let resources = ShutdownResources {
            monitor: self.monitor.take(),
            tray: self.tray.take(),
        };
        if let Err(error) = shutdown.send(resources) {
            // Do not synchronously drop/join a blocked native worker on GTK.
            std::mem::forget(error.0);
            self.hold.take();
            self.application.quit();
        }
    }

    fn is_shutting_down(&self) -> bool {
        matches!(&self.lifecycle, Lifecycle::ShuttingDown)
    }
}

fn shutdown_coordinator() -> io::Result<(mpsc::Sender<ShutdownResources>, Receiver<()>)> {
    let (sender, requests) = mpsc::channel::<ShutdownResources>();
    let (finished, stopped) = mpsc::channel();
    thread::Builder::new().name("deskeye-shutdown".into()).spawn(move || {
        let Ok(resources) = requests.recv() else { return; };
        let deadline = Instant::now() + SHUTDOWN_TIMEOUT;
        let mut pending = Vec::new();
        if let Some(tray) = resources.tray {
            let (done, receiver) = mpsc::channel();
            if thread::Builder::new().name("deskeye-tray-stop".into()).spawn(move || { tray.shutdown(); let _ = done.send(()); }).is_ok() { pending.push(receiver); }
        }
        if let Some(monitor) = resources.monitor {
            let monitor = Arc::new(Mutex::new(Some(monitor)));
            let owned = Arc::clone(&monitor);
            let (done, receiver) = mpsc::channel();
            if thread::Builder::new().name("deskeye-monitor-stop".into()).spawn(move || {
                if let Ok(mut monitor) = owned.lock() && let Some(mut monitor) = monitor.take() { monitor.stop(); }
                let _ = done.send(());
            }).is_ok() { pending.push(receiver); }
            else { std::mem::forget(monitor); }
        }
        for done in pending {
            if done.recv_timeout(deadline.saturating_duration_since(Instant::now())).is_err() {
                eprintln!("DeskEye shutdown deadline reached; exiting with a native worker still stopping");
            }
        }
        let _ = finished.send(());
    })?;
    Ok((sender, stopped))
}

fn startup_error(application: &gtk4::Application, message: &str) {
    let dialog = gtk4::MessageDialog::builder()
        .application(application)
        .message_type(gtk4::MessageType::Error)
        .buttons(gtk4::ButtonsType::Close)
        .text("DeskEye could not start")
        .secondary_text(message)
        .build();
    let application = application.clone();
    dialog.connect_response(move |dialog, _| {
        dialog.close();
        application.quit();
    });
    dialog.present();
}

fn requested_config_path(
    arguments: &[OsString],
    cwd: Option<&Path>,
    default: &Path,
) -> Result<PathBuf, String> {
    let mut requested = None;
    let mut arguments = arguments.iter().skip(1);
    while let Some(argument) = arguments.next() {
        if argument == "--config" {
            requested = Some(arguments.next().ok_or("--config requires a path")?.clone());
        } else if let Some(path) = argument.to_string_lossy().strip_prefix("--config=") {
            requested = Some(OsString::from(path));
        }
    }
    let path = requested
        .map(PathBuf::from)
        .unwrap_or_else(|| default.to_path_buf());
    let cwd = cwd
        .map(Path::to_path_buf)
        .unwrap_or(std::env::current_dir().map_err(|error| error.to_string())?);
    Ok(absolute_path(&path, &cwd))
}

fn absolute_path(path: &Path, cwd: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() && !normalized.has_root() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controls_only_become_ready_from_a_live_starting_session() {
        use std::os::unix::net::UnixStream;
        let (host, peer) = UnixStream::pair().unwrap();
        let now = Instant::now();
        let mut controls = Controls::Starting {
            connection: HostConnection::new(host).unwrap(),
            since: now,
        };
        assert!(!controls.is_ready());
        assert!(!controls.expired(now));
        assert!(controls.expired(now + UI_START_TIMEOUT));
        assert!(controls.mark_ready());
        assert!(controls.is_ready());
        assert!(controls.connection().is_some());
        assert!(!controls.expired(now + UI_START_TIMEOUT));
        assert!(!controls.mark_ready()); // A duplicate Ready cannot reinitialize drafts.
        controls = Controls::Offline;
        assert!(controls.connection().is_none());
        assert!(!controls.mark_ready());
        drop(peer);
    }

    #[test]
    fn quit_deadlines_only_apply_while_waiting_for_the_helper() {
        let now = Instant::now();
        assert!(!QuitRequest::Idle.expired(now + SHUTDOWN_TIMEOUT));
        assert!(!QuitRequest::Pending.expired(now + SHUTDOWN_TIMEOUT));
        let waiting = QuitRequest::AwaitingUi(now);
        assert!(!waiting.expired(now));
        assert!(waiting.expired(now + SHUTDOWN_TIMEOUT));
    }

    #[test]
    fn config_requests_do_not_collide_across_ui_restarts() {
        let mut requests = ConfigRequests::default();
        let first = requests.register(1, 1).unwrap();
        let second = requests.register(2, 1).unwrap();
        assert_ne!(first, second);
        assert_eq!(
            requests.complete(first),
            Some(ConfigRequest {
                generation: 1,
                client_id: 1
            })
        );
        assert_eq!(
            requests.complete(second),
            Some(ConfigRequest {
                generation: 2,
                client_id: 1
            })
        );
    }

    #[test]
    fn config_request_backlog_is_bounded() {
        let mut requests = ConfigRequests::default();
        for id in 0..64 {
            requests.register(1, id).unwrap();
        }
        assert!(requests.register(1, 64).is_err());
    }

    #[test]
    fn launcher_paths_resolve_against_invoking_directory_without_loading_config() {
        let args = ["deskeye".into(), "--config=./settings/user.toml".into()];
        assert_eq!(
            requested_config_path(&args, Some(Path::new("/launcher")), Path::new("/default"))
                .unwrap(),
            Path::new("/launcher/settings/user.toml")
        );
        assert_eq!(
            requested_config_path(
                &["deskeye".into()],
                Some(Path::new("/launcher")),
                Path::new("/default")
            )
            .unwrap(),
            Path::new("/default")
        );
    }
}
