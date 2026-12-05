use std::{
    io,
    time::{Duration, Instant},
};

use crate::osal::activity::ActivitySource;

pub(super) type ActivitySourceFactory =
    Box<dyn FnMut() -> io::Result<Box<dyn ActivitySource>> + Send>;

pub(super) const ACTIVITY_RETRY_INITIAL: Duration = Duration::from_secs(1);
pub(super) const ACTIVITY_RETRY_MAX: Duration = Duration::from_secs(60);

#[derive(Clone, Copy)]
pub(super) struct ActivitySampleTime {
    pub monotonic: Instant,
    pub wall_unix: i64,
}

pub(super) struct ActivityFailure {
    pub error: io::Error,
    pub cutoff: ActivitySampleTime,
    pub report: bool,
}

pub(super) enum ActivityPoll {
    NotDue,
    Reconnected,
    RetryScheduled,
    Sample {
        idle: Duration,
        at: Instant,
        wall_unix: i64,
    },
    Failed(ActivityFailure),
}

/// Owns the activity provider lifecycle and retry bookkeeping.
pub(super) struct ActivityMonitor {
    source: Option<Box<dyn ActivitySource>>,
    factory: ActivitySourceFactory,
    retry_delay: Duration,
    failure_reported: bool,
    last_sample: Option<ActivitySampleTime>,
    next_at: Instant,
}

impl ActivityMonitor {
    pub fn new(factory: ActivitySourceFactory, now: Instant) -> Self {
        Self {
            source: None,
            factory,
            retry_delay: ACTIVITY_RETRY_INITIAL,
            failure_reported: false,
            last_sample: None,
            next_at: now,
        }
    }

    pub fn connect(&mut self) -> io::Result<()> {
        self.source = Some((self.factory)()?);
        Ok(())
    }

    pub fn deadline(&self) -> Instant {
        self.next_at
    }

    #[cfg(test)]
    pub fn is_connected(&self) -> bool {
        self.source.is_some()
    }

    pub fn poll(&mut self, now: Instant, poll_interval: Duration) -> ActivityPoll {
        if now < self.next_at {
            return ActivityPoll::NotDue;
        }
        if self.source.is_none() {
            return match self.connect() {
                Ok(()) => {
                    self.next_at = Instant::now();
                    ActivityPoll::Reconnected
                }
                Err(_) => {
                    self.schedule_retry(Instant::now());
                    ActivityPoll::RetryScheduled
                }
            };
        }

        let result = self
            .source
            .as_mut()
            .expect("activity source checked")
            .idle_duration();
        let sampled_at = Instant::now();
        let wall_unix = unix_now();
        match result {
            Ok(idle) => {
                self.next_at = sampled_at + poll_interval;
                ActivityPoll::Sample {
                    idle,
                    at: sampled_at,
                    wall_unix,
                }
            }
            Err(error) => ActivityPoll::Failed(self.fail(error, sampled_at, wall_unix)),
        }
    }

    pub fn fail(
        &mut self,
        error: io::Error,
        failed_at: Instant,
        failed_wall: i64,
    ) -> ActivityFailure {
        self.source = None;
        let cutoff = self.last_sample.unwrap_or(ActivitySampleTime {
            monotonic: failed_at,
            wall_unix: failed_wall,
        });
        let report = !self.failure_reported;
        self.failure_reported = true;
        self.schedule_retry(failed_at);
        ActivityFailure {
            error,
            cutoff,
            report,
        }
    }

    pub fn record_success(&mut self, at: Instant, wall_unix: i64) {
        self.retry_delay = ACTIVITY_RETRY_INITIAL;
        self.failure_reported = false;
        self.last_sample = Some(ActivitySampleTime {
            monotonic: at,
            wall_unix,
        });
    }

    fn schedule_retry(&mut self, now: Instant) {
        let delay = self.retry_delay;
        self.next_at = now + delay;
        self.retry_delay = delay.saturating_mul(2).min(ACTIVITY_RETRY_MAX);
    }

    #[cfg(test)]
    pub fn set_source_for_test(&mut self, source: Box<dyn ActivitySource>) {
        self.source = Some(source);
    }

    #[cfg(test)]
    pub fn set_due_for_test(&mut self, at: Instant) {
        self.next_at = at;
    }

    #[cfg(test)]
    pub fn retry_delay_for_test(&self) -> Duration {
        self.retry_delay
    }

    #[cfg(test)]
    pub fn set_retry_delay_for_test(&mut self, delay: Duration) {
        self.retry_delay = delay;
    }

    #[cfg(test)]
    pub fn schedule_retry_for_test(&mut self, now: Instant) {
        self.schedule_retry(now);
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}
