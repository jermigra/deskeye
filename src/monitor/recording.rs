use std::time::{Instant, SystemTime};

use chrono::{Local, NaiveDate};

use crate::{
    domain::DeskPosition,
    history::{HistoryStore, StandingGoalAchievement},
    osal::suspend::SuspendDetector,
};

use super::events::HistorySnapshot;

/// Owns persisted intervals and the bookkeeping for the currently open one.
pub(super) struct HistoryRecorder {
    store: Option<HistoryStore>,
    session: Option<i64>,
    last_checkpoint: i64,
    last_input: Option<i64>,
    suspend_detector: Box<dyn SuspendDetector>,
}

impl HistoryRecorder {
    pub fn new(store: Option<HistoryStore>, suspend_detector: Box<dyn SuspendDetector>) -> Self {
        Self {
            store,
            session: None,
            last_checkpoint: 0,
            last_input: None,
            suspend_detector,
        }
    }

    #[cfg(test)]
    pub fn store(&self) -> Option<&HistoryStore> {
        self.store.as_ref()
    }

    #[cfg(test)]
    pub fn store_mut(&mut self) -> Option<&mut HistoryStore> {
        self.store.as_mut()
    }

    pub fn session_id(&self) -> Option<i64> {
        self.session
    }

    pub fn last_checkpoint(&self) -> i64 {
        self.last_checkpoint
    }

    pub fn set_last_checkpoint(&mut self, at: i64) {
        self.last_checkpoint = at;
    }

    pub fn last_input(&self) -> Option<i64> {
        self.last_input
    }

    pub fn set_last_input(&mut self, at: i64) {
        self.last_input = Some(at);
    }

    pub fn observe_suspend(
        &mut self,
        now: Instant,
        system_now: SystemTime,
    ) -> Option<crate::osal::suspend::SuspendEvent> {
        self.suspend_detector.observe(now, system_now)
    }

    pub fn start_session(&mut self, position: DeskPosition, at: i64) -> rusqlite::Result<()> {
        self.session = None;
        let Some(store) = &mut self.store else {
            return Ok(());
        };
        let session = store.start_session(position, at)?;
        self.session = Some(session);
        self.last_checkpoint = at;
        Ok(())
    }

    pub fn checkpoint(&mut self, at: i64) -> rusqlite::Result<()> {
        let (Some(store), Some(session)) = (&mut self.store, self.session) else {
            return Ok(());
        };
        store.checkpoint_session(session, at)?;
        self.last_checkpoint = at;
        Ok(())
    }

    pub fn finish_session(&mut self, at: i64) -> rusqlite::Result<()> {
        if let Some(session) = self.session.take()
            && let Some(store) = &mut self.store
        {
            store.finish_session(session, at)?;
        }
        Ok(())
    }

    pub fn trim_after(&mut self, at: i64) -> rusqlite::Result<()> {
        let result = match &mut self.store {
            Some(store) => store.trim_after(at),
            None => Ok(()),
        };
        self.session = None;
        self.last_checkpoint = at;
        result
    }

    pub fn clear(&mut self) -> Option<rusqlite::Result<()>> {
        let store = self.store.as_mut()?;
        let result = store.clear();
        if result.is_ok() {
            self.session = None;
        }
        Some(result)
    }

    pub fn record_standing_goal(
        &mut self,
        date: NaiveDate,
        goal_minutes: u64,
    ) -> rusqlite::Result<Option<StandingGoalAchievement>> {
        if goal_minutes == 0 {
            return Ok(None);
        }
        let Some(store) = &mut self.store else {
            return Ok(None);
        };
        let Some(achieved_at_unix) = store.standing_goal_achieved_at(date, goal_minutes)? else {
            return Ok(None);
        };
        if !store.record_goal_achievement(date, goal_minutes, achieved_at_unix)? {
            return Ok(None);
        }
        Ok(Some(StandingGoalAchievement {
            date,
            goal_minutes,
            achieved_at_unix,
        }))
    }

    pub fn snapshot(
        &self,
        selected_date: Option<NaiveDate>,
    ) -> Option<rusqlite::Result<HistorySnapshot>> {
        let store = self.store.as_ref()?;
        Some((|| {
            let today = Local::now().date_naive();
            let dates = store.dates(365)?;
            let summaries = dates
                .iter()
                .map(|date| store.summary(*date))
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let achievements = store.goal_achievements()?;
            Ok(HistorySnapshot {
                today: store.summary(today)?,
                dates,
                summaries,
                achievements,
                selected: selected_date.map(|date| store.summary(date)).transpose()?,
            })
        })())
    }

    #[cfg(test)]
    pub fn set_store_for_test(&mut self, store: HistoryStore) {
        self.store = Some(store);
    }

    #[cfg(test)]
    pub fn set_suspend_detector_for_test(&mut self, detector: Box<dyn SuspendDetector>) {
        self.suspend_detector = detector;
    }
}
