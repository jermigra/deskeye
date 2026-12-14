use std::time::Instant;

use crate::domain::DeskPosition;

use super::{ActivityStatus, MonitorState};

/// Keeps position elapsed-time rules independent of the monitor's event flow.
pub(super) struct PositionTimer;

impl PositionTimer {
    pub fn exclude_suspend(state: &mut MonitorState, duration: std::time::Duration) {
        if let Some(since) = &mut state.position_since {
            *since += duration;
        }
    }

    pub fn set_position(state: &mut MonitorState, position: DeskPosition, at: Instant) {
        state.position = Some(position);
        state.paused_position_elapsed = None;
        state.position_since = (!state.timer_paused).then_some(at);
    }

    pub fn clear_position(state: &mut MonitorState) {
        state.position = None;
        state.position_since = None;
        state.paused_position_elapsed = None;
    }

    pub fn activity_changed(
        state: &mut MonitorState,
        previous: &ActivityStatus,
        capture_unavailable_since: Option<Instant>,
        now: Instant,
    ) -> bool {
        if matches!(previous, ActivityStatus::Unavailable(_))
            && state.activity == ActivityStatus::Active
        {
            // Activity outages freeze the timer, but recovery starts a fresh
            // interval rather than restoring time from before the outage.
            state.paused_position_elapsed = None;
        }
        Self::update_pause(state, capture_unavailable_since, now)
    }

    pub fn update_pause(
        state: &mut MonitorState,
        capture_unavailable_since: Option<Instant>,
        now: Instant,
    ) -> bool {
        let activity_paused = state.activity != ActivityStatus::Active;
        let inactive = state.activity == ActivityStatus::Inactive;
        let capture_paused = capture_unavailable_since.is_some();
        let paused = capture_paused || activity_paused;
        if paused == state.timer_paused {
            if paused && inactive {
                return state.paused_position_elapsed.take().is_some()
                    || state.position_since.take().is_some();
            }
            return false;
        }
        state.timer_paused = paused;
        if paused {
            let paused_at = if capture_paused && !activity_paused {
                capture_unavailable_since.unwrap_or(now)
            } else {
                now
            };
            let preserve_elapsed = !inactive
                && (matches!(state.activity, ActivityStatus::Unavailable(_))
                    || (capture_paused && !activity_paused));
            state.paused_position_elapsed = if preserve_elapsed {
                state
                    .position_since
                    .map(|since| paused_at.saturating_duration_since(since))
                    .or(state.paused_position_elapsed)
            } else {
                None
            };
            state.position_since = None;
        } else {
            let paused_elapsed = state.paused_position_elapsed.take();
            state.position_since = state.position.map(|_| {
                paused_elapsed
                    .and_then(|elapsed| now.checked_sub(elapsed))
                    .unwrap_or(now)
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn activity_outage_freezes_elapsed_then_recovery_starts_fresh() {
        let started = Instant::now();
        let failed = started + Duration::from_secs(40);
        let recovered = failed + Duration::from_secs(30);
        let mut state = MonitorState {
            activity: ActivityStatus::Active,
            position: Some(DeskPosition::Sitting),
            position_since: Some(started),
            ..MonitorState::default()
        };

        state.activity = ActivityStatus::Unavailable("test outage".into());
        assert!(PositionTimer::activity_changed(
            &mut state,
            &ActivityStatus::Active,
            None,
            failed,
        ));
        assert_eq!(state.paused_position_elapsed, Some(Duration::from_secs(40)));
        assert_eq!(state.position_since, None);

        state.activity = ActivityStatus::Active;
        assert!(PositionTimer::activity_changed(
            &mut state,
            &ActivityStatus::Unavailable("test outage".into()),
            None,
            recovered,
        ));
        assert_eq!(state.paused_position_elapsed, None);
        assert_eq!(state.position_since, Some(recovered));
    }

    #[test]
    fn confirmed_inactivity_resets_elapsed_position_time() {
        let started = Instant::now() - Duration::from_secs(60);
        let now = Instant::now();
        let mut state = MonitorState {
            activity: ActivityStatus::Active,
            position: Some(DeskPosition::Standing),
            position_since: Some(started),
            ..MonitorState::default()
        };

        state.activity = ActivityStatus::Inactive;
        PositionTimer::activity_changed(&mut state, &ActivityStatus::Active, None, now);

        assert!(state.timer_paused);
        assert_eq!(state.paused_position_elapsed, None);
        assert_eq!(state.position_elapsed(now), Some(Duration::ZERO));
    }
}
