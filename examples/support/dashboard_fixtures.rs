use std::time::{Duration, Instant};

use chrono::NaiveDate;
use deskeye::{
    domain::{DeskPosition, MotionDirection, MotionStatus, TransitionProgress},
    history::DailySummary,
    monitor::{ActivityStatus, MonitorState},
};

pub struct DashboardFixture {
    pub name: &'static str,
    pub state: MonitorState,
    pub today: Option<DailySummary>,
    pub displayed_motion: MotionStatus,
    pub standing_goal_minutes: u64,
}

pub fn all() -> Vec<DashboardFixture> {
    let today = Some(DailySummary {
        date: NaiveDate::from_ymd_opt(2026, 1, 2).expect("valid fixture date"),
        sitting_seconds: 7_200,
        standing_seconds: 2_400,
        sitting_sessions: 3,
        standing_sessions: 2,
    });
    let mut rising = state(Some(DeskPosition::Sitting), ActivityStatus::Active);
    rising.transition_progress = TransitionProgress {
        candidate_direction: Some(MotionDirection::Down),
        motion_elapsed: Duration::from_secs(5),
        stability_elapsed: Duration::ZERO,
        uncertain_elapsed: Duration::ZERO,
        last_reason: None,
    };
    let mut away = state(Some(DeskPosition::Sitting), ActivityStatus::Inactive);
    away.timer_paused = true;
    away.position_since = None;
    let mut disconnected = state(Some(DeskPosition::Standing), ActivityStatus::Active);
    disconnected.camera_connected = false;
    disconnected.warnings.camera = Some("Reconnecting to desk camera".into());
    let mut reminder = state(Some(DeskPosition::Sitting), ActivityStatus::Active);
    reminder.sitting_reminder_active = true;

    vec![
        DashboardFixture {
            name: "Sitting · stable",
            state: state(Some(DeskPosition::Sitting), ActivityStatus::Active),
            today,
            displayed_motion: MotionStatus::Observing,
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Standing · stable",
            state: state(Some(DeskPosition::Standing), ActivityStatus::Active),
            today,
            displayed_motion: MotionStatus::Observing,
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Desk rising",
            state: rising,
            today,
            displayed_motion: MotionStatus::Moving(MotionDirection::Down),
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Away · timer paused",
            state: away,
            today,
            displayed_motion: MotionStatus::Observing,
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Activity unavailable",
            state: state(
                Some(DeskPosition::Sitting),
                ActivityStatus::Unavailable("desktop activity detection unavailable".into()),
            ),
            today: None,
            displayed_motion: MotionStatus::Observing,
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Camera disconnected",
            state: disconnected,
            today,
            displayed_motion: MotionStatus::Observing,
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Position not set",
            state: state(None, ActivityStatus::Active),
            today: None,
            displayed_motion: MotionStatus::InsufficientEvidence,
            standing_goal_minutes: 60,
        },
        DashboardFixture {
            name: "Stand reminder",
            state: reminder,
            today,
            displayed_motion: MotionStatus::Observing,
            standing_goal_minutes: 60,
        },
    ]
}

fn state(position: Option<DeskPosition>, activity: ActivityStatus) -> MonitorState {
    let timer_paused = activity != ActivityStatus::Active;
    MonitorState {
        camera_index: Some(0),
        camera_connected: true,
        position,
        position_since: position
            .filter(|_| !timer_paused)
            .map(|_| Instant::now() - Duration::from_secs(23 * 60)),
        timer_paused,
        activity,
        ..MonitorState::default()
    }
}

#[cfg(test)]
mod tests {
    use super::all;

    #[test]
    fn preview_covers_normal_and_degraded_dashboard_states() {
        let fixtures = all();
        assert_eq!(fixtures.len(), 8);
        assert!(fixtures.iter().any(|fixture| fixture.name == "Desk rising"));
        assert!(
            fixtures
                .iter()
                .any(|fixture| fixture.name == "Camera disconnected")
        );
        assert!(
            fixtures
                .iter()
                .any(|fixture| fixture.name == "Activity unavailable")
        );
        assert!(
            fixtures
                .iter()
                .any(|fixture| fixture.name == "Stand reminder")
        );
    }
}
