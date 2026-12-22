use std::{
    io,
    sync::mpsc::{self, Sender, SyncSender},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ksni::{
    ToolTip,
    blocking::TrayMethods,
    menu::{MenuItem, StandardItem},
};

use super::icons::{APPLICATION_ID, Artwork};
use crate::{
    domain::DeskPosition,
    monitor::{ActivityStatus, MonitorState},
    ui::Page,
};

/// An action requested by a tray menu or a StatusNotifier host callback.
///
/// The desktop controller receives these through a standard channel; tray
/// callbacks never access GTK or the desktop runtime directly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TrayAction {
    OpenPage(Page),
    CorrectPosition,
    Quit,
    TrayUnavailable,
    TrayAvailable,
}

/// The small, toolkit-independent status snapshot displayed by the tray.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TrayStatus {
    pub position: Option<DeskPosition>,
    pub elapsed: Option<Duration>,
    /// Match the TUI: draw a person only while activity is positively active.
    pub activity_active: bool,
    pub paused: bool,
    pub warning: bool,
    pub reminder: bool,
}

impl TrayStatus {
    pub(crate) fn from_state(state: &MonitorState, now: Instant) -> Self {
        Self {
            position: state.position,
            elapsed: state
                .position_elapsed(now)
                .map(|elapsed| Duration::from_secs(elapsed.as_secs() / 60 * 60)),
            activity_active: state.activity == ActivityStatus::Active,
            paused: state.timer_paused,
            warning: !state.warnings.entries().is_empty(),
            reminder: state.sitting_reminder_active,
        }
    }
}

/// Owns the KSNI service handle and provides the desktop controller's adapter.
pub(crate) struct TrayController {
    commands: SyncSender<TrayCommand>,
    worker: Option<JoinHandle<()>>,
}

enum TrayCommand {
    Update(TrayStatus),
    Shutdown,
}

impl TrayController {
    /// Start the tray service.
    ///
    /// Session-bus and service startup run on the tray worker so they cannot
    /// block GTK. Startup failures and watcher changes are reported as
    /// `TrayAction`s; only failure to create the worker is returned here.
    pub(crate) fn spawn(sender: Sender<TrayAction>) -> io::Result<Self> {
        let (commands, requests) = mpsc::sync_channel(1);
        let worker = thread::Builder::new()
            .name("deskeye-tray".into())
            .spawn(move || {
                let tray = DeskEyeTray {
                    sender: sender.clone(),
                    status: TrayStatus::default(),
                };
                let handle = match tray.assume_sni_available(true).spawn() {
                    Ok(handle) => handle,
                    Err(error) => {
                        let _ = sender.send(TrayAction::TrayUnavailable);
                        eprintln!("could not start the DeskEye panel indicator: {error}");
                        return;
                    }
                };
                while let Ok(command) = requests.recv() {
                    match command {
                        TrayCommand::Update(status) => {
                            if handle.update(|tray| tray.status = status).is_none() {
                                let _ = sender.send(TrayAction::TrayUnavailable);
                                break;
                            }
                        }
                        TrayCommand::Shutdown => break,
                    }
                }
                handle.shutdown().wait();
            })?;
        Ok(Self {
            commands,
            worker: Some(worker),
        })
    }

    /// Replace the current status shown by the tray.
    pub(crate) fn update(&self, status: TrayStatus) -> bool {
        // A slow panel must not build an unbounded backlog or block GTK.
        // Intermediate status snapshots are replaceable; the next update will
        // retry once the single queued snapshot has been consumed.
        self.commands.try_send(TrayCommand::Update(status)).is_ok()
    }

    /// Stop the tray service and wait for its shutdown to complete.
    pub(crate) fn shutdown(mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.commands.send(TrayCommand::Shutdown);
            let _ = worker.join();
        }
    }
}

struct DeskEyeTray {
    sender: Sender<TrayAction>,
    status: TrayStatus,
}

impl ksni::Tray for DeskEyeTray {
    const MENU_ON_ACTIVATE: bool = false;

    fn activate(&mut self, _x: i32, _y: i32) {
        let _ = self.sender.send(TrayAction::OpenPage(Page::Dashboard));
    }

    fn id(&self) -> String {
        APPLICATION_ID.into()
    }

    fn title(&self) -> String {
        "DeskEye".into()
    }

    fn icon_name(&self) -> String {
        status_icon_name(self.status).into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        status_artwork(self.status).pixmaps()
    }

    fn tool_tip(&self) -> ToolTip {
        ToolTip {
            icon_name: status_icon_name(self.status).into(),
            title: "DeskEye desk position".into(),
            description: status_text(self.status),
            ..Default::default()
        }
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = vec![
            StandardItem {
                label: status_text(self.status),
                enabled: false,
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
        ];
        items.extend([
            action_item(
                "Open DeskEye",
                MenuAction::OpenPage(Page::Dashboard),
                true,
                &self.sender,
            ),
            action_item(
                "History",
                MenuAction::OpenPage(Page::History),
                true,
                &self.sender,
            ),
            action_item(
                "Diagnostics",
                MenuAction::OpenPage(Page::Diagnostics),
                true,
                &self.sender,
            ),
            action_item(
                "Settings",
                MenuAction::OpenPage(Page::Settings),
                true,
                &self.sender,
            ),
            MenuItem::Separator,
            action_item(
                "Correct desk position",
                MenuAction::CorrectPosition,
                correction_enabled(self.status),
                &self.sender,
            ),
            action_item("Quit DeskEye", MenuAction::Quit, true, &self.sender),
        ]);
        items
    }

    fn watcher_offline(&self, _reason: ksni::OfflineReason) -> bool {
        let _ = self.sender.send(TrayAction::TrayUnavailable);
        // Keep the service alive: the watcher may return after a shell restart.
        true
    }

    fn watcher_online(&self) {
        let _ = self.sender.send(TrayAction::TrayAvailable);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MenuAction {
    OpenPage(Page),
    CorrectPosition,
    Quit,
}

impl From<MenuAction> for TrayAction {
    fn from(action: MenuAction) -> Self {
        match action {
            MenuAction::OpenPage(page) => Self::OpenPage(page),
            MenuAction::CorrectPosition => Self::CorrectPosition,
            MenuAction::Quit => Self::Quit,
        }
    }
}

fn action_item(
    label: &str,
    action: MenuAction,
    enabled: bool,
    sender: &Sender<TrayAction>,
) -> MenuItem<DeskEyeTray> {
    let sender = sender.clone();
    StandardItem {
        label: label.into(),
        enabled,
        activate: Box::new(move |_| {
            let _ = sender.send(action.into());
        }),
        ..Default::default()
    }
    .into()
}

fn correction_enabled(status: TrayStatus) -> bool {
    status.position.is_some()
}

fn status_icon_name(status: TrayStatus) -> &'static str {
    status_artwork(status).icon_name()
}

fn status_artwork(status: TrayStatus) -> Artwork {
    match status.position {
        Some(DeskPosition::Sitting) if !status.activity_active => Artwork::SittingAway,
        Some(DeskPosition::Standing) if !status.activity_active => Artwork::StandingAway,
        Some(DeskPosition::Sitting) => Artwork::Sitting,
        Some(DeskPosition::Standing) => Artwork::Standing,
        None => Artwork::Application,
    }
}

fn status_text(status: TrayStatus) -> String {
    let mut parts = vec![
        match status.position {
            Some(DeskPosition::Sitting) => "Sitting",
            Some(DeskPosition::Standing) => "Standing",
            None => "Position unknown",
        }
        .to_owned(),
    ];

    if let Some(elapsed) = status.elapsed {
        parts.push(format_elapsed(elapsed));
    }
    if status.paused {
        parts.push("Timer paused".into());
    }
    if status.warning {
        parts.push("Warning active".into());
    }
    if status.reminder {
        parts.push("Sitting reminder active".into());
    }

    parts.join(". ")
}

fn format_elapsed(elapsed: Duration) -> String {
    let total_minutes = elapsed.as_secs() / 60;
    if total_minutes == 0 {
        return "Less than 1 minute elapsed".into();
    }

    let hours = total_minutes / 60;
    let minutes = total_minutes % 60;
    match (hours, minutes) {
        (0, minutes) => format!("{minutes} {} elapsed", plural(minutes, "minute")),
        (hours, 0) => format!("{hours} {} elapsed", plural(hours, "hour")),
        (hours, minutes) => format!(
            "{hours} {} {minutes} {} elapsed",
            plural(hours, "hour"),
            plural(minutes, "minute")
        ),
    }
}

fn plural(value: u64, unit: &str) -> &'static str {
    if value == 1 {
        match unit {
            "hour" => "hour",
            _ => "minute",
        }
    } else {
        match unit {
            "hour" => "hours",
            _ => "minutes",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_update_queue_reports_that_the_latest_status_needs_retrying() {
        let (commands, requests) = mpsc::sync_channel(1);
        let tray = TrayController {
            commands,
            worker: None,
        };
        let initial = TrayStatus::default();
        let latest = TrayStatus {
            warning: true,
            ..initial
        };
        assert!(tray.update(initial));
        assert!(!tray.update(latest));
        assert!(
            matches!(requests.try_recv(), Ok(TrayCommand::Update(status)) if status == initial)
        );
        assert!(tray.update(latest));
        assert!(matches!(requests.try_recv(), Ok(TrayCommand::Update(status)) if status == latest));
    }

    #[test]
    fn menu_actions_map_to_desktop_actions() {
        assert_eq!(
            TrayAction::from(MenuAction::OpenPage(Page::History)),
            TrayAction::OpenPage(Page::History)
        );
        assert_eq!(
            TrayAction::from(MenuAction::OpenPage(Page::Diagnostics)),
            TrayAction::OpenPage(Page::Diagnostics)
        );
        assert_eq!(
            TrayAction::from(MenuAction::OpenPage(Page::Settings)),
            TrayAction::OpenPage(Page::Settings)
        );
        assert_eq!(
            TrayAction::from(MenuAction::CorrectPosition),
            TrayAction::CorrectPosition
        );
        assert_eq!(TrayAction::from(MenuAction::Quit), TrayAction::Quit);
    }

    #[test]
    fn primary_activation_opens_the_controls_without_monitor_commands() {
        use ksni::Tray;
        let (sender, received) = mpsc::channel();
        let mut tray = DeskEyeTray {
            sender,
            status: TrayStatus::default(),
        };
        tray.activate(0, 0);
        assert_eq!(
            received.try_recv().unwrap(),
            TrayAction::OpenPage(Page::Dashboard)
        );
    }

    #[test]
    fn status_text_and_icon_describe_position_and_attention_without_color() {
        let sitting = TrayStatus {
            position: Some(DeskPosition::Sitting),
            activity_active: true,
            elapsed: Some(Duration::from_secs(3_600)),
            ..Default::default()
        };
        assert_eq!(status_icon_name(sitting), Artwork::Sitting.icon_name());
        assert_eq!(status_text(sitting), "Sitting. 1 hour elapsed");

        let standing = TrayStatus {
            position: Some(DeskPosition::Standing),
            activity_active: true,
            elapsed: Some(Duration::from_secs(5_400)),
            paused: true,
            reminder: true,
            ..Default::default()
        };
        assert_eq!(status_icon_name(standing), Artwork::Standing.icon_name());
        assert_eq!(
            status_text(standing),
            "Standing. 1 hour 30 minutes elapsed. Timer paused. Sitting reminder active"
        );

        let unknown = TrayStatus::default();
        assert_eq!(status_icon_name(unknown), APPLICATION_ID);
        assert_eq!(status_text(unknown), "Position unknown");

        let warning = TrayStatus {
            warning: true,
            ..standing
        };
        assert_eq!(status_icon_name(warning), Artwork::Standing.icon_name());
        assert!(status_text(warning).contains("Warning active"));
        assert_eq!(
            status_icon_name(TrayStatus {
                warning: true,
                ..TrayStatus::default()
            }),
            APPLICATION_ID
        );
    }

    #[test]
    fn embedded_pixmaps_distinguish_both_desk_positions_and_unknown_state() {
        let sitting = status_artwork(TrayStatus {
            position: Some(DeskPosition::Sitting),
            activity_active: true,
            ..Default::default()
        })
        .pixmaps();
        let standing = status_artwork(TrayStatus {
            position: Some(DeskPosition::Standing),
            activity_active: true,
            ..Default::default()
        })
        .pixmaps();
        let unknown = Artwork::Application.pixmaps();
        for ((sitting, standing), unknown) in sitting.iter().zip(&standing).zip(&unknown) {
            assert_ne!(sitting.data, standing.data);
            assert_ne!(unknown.data, standing.data);
            assert!(sitting.data.iter().any(|channel| *channel != 0));
        }
    }

    #[test]
    fn activity_changes_refresh_the_tray_without_a_position_or_timer_change() {
        for position in [DeskPosition::Sitting, DeskPosition::Standing] {
            let now = Instant::now();
            let mut state = MonitorState {
                position: Some(position),
                activity: ActivityStatus::Active,
                timer_paused: true,
                ..Default::default()
            };
            let active = TrayStatus::from_state(&state, now);
            assert!(active.activity_active); // A camera-related pause is not inactivity.
            state.activity = ActivityStatus::Inactive;
            let away = TrayStatus::from_state(&state, now);
            assert_eq!(active.position, away.position);
            assert_eq!(active.elapsed, away.elapsed);
            assert_eq!(active.paused, away.paused);
            assert_ne!(active, away); // The desktop's cached status must be invalidated.
            assert_eq!(
                status_icon_name(away),
                match position {
                    DeskPosition::Sitting => Artwork::SittingAway.icon_name(),
                    DeskPosition::Standing => Artwork::StandingAway.icon_name(),
                }
            );
            for (occupied, empty) in status_artwork(active)
                .pixmaps()
                .iter()
                .zip(status_artwork(away).pixmaps())
            {
                assert_ne!(occupied.data, empty.data);
            }
            state.activity = ActivityStatus::Active;
            assert_eq!(TrayStatus::from_state(&state, now), active);
            state.activity = ActivityStatus::Unavailable("idle backend unavailable".into());
            assert!(!TrayStatus::from_state(&state, now).activity_active);
            assert_eq!(
                status_icon_name(TrayStatus::from_state(&state, now)),
                status_icon_name(away)
            );
        }
    }

    #[test]
    fn correction_is_enabled_only_when_position_is_known() {
        assert!(!correction_enabled(TrayStatus::default()));
        assert!(correction_enabled(TrayStatus {
            position: Some(DeskPosition::Sitting),
            ..Default::default()
        }));
    }
}
