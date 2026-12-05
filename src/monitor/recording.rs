use std::time::{Instant, SystemTime};

use crate::{domain::DeskPosition, history::HistoryStore, osal::suspend::SuspendDetector};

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

    pub fn store(&self) -> Option<&HistoryStore> {
        self.store.as_ref()
    }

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

    pub fn observe_suspend(&mut self, now: Instant, system_now: SystemTime) -> bool {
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

    #[cfg(test)]
    pub fn set_store_for_test(&mut self, store: HistoryStore) {
        self.store = Some(store);
    }

    #[cfg(test)]
    pub fn set_suspend_detector_for_test(&mut self, detector: Box<dyn SuspendDetector>) {
        self.suspend_detector = detector;
    }
}
