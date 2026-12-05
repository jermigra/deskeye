//! Local, privacy-preserving posture history.

use std::{io, path::PathBuf};

use chrono::{Local, NaiveDate, TimeZone};
use rusqlite::{Connection, params};

use crate::domain::DeskPosition;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DailySummary {
    pub date: NaiveDate,
    pub sitting_seconds: u64,
    pub standing_seconds: u64,
    pub sitting_sessions: u64,
    pub standing_sessions: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StandingGoalAchievement {
    pub date: NaiveDate,
    pub goal_minutes: u64,
    pub achieved_at_unix: i64,
}

impl DailySummary {
    pub fn standing_percent(self) -> Option<u8> {
        let total = self.sitting_seconds + self.standing_seconds;
        (total > 0).then(|| ((self.standing_seconds * 100 + total / 2) / total) as u8)
    }

    pub fn average_sitting_seconds(self) -> Option<u64> {
        (self.sitting_sessions > 0).then(|| self.sitting_seconds / self.sitting_sessions)
    }

    pub fn average_standing_seconds(self) -> Option<u64> {
        (self.standing_sessions > 0).then(|| self.standing_seconds / self.standing_sessions)
    }
}

pub struct HistoryStore {
    connection: Connection,
}

impl HistoryStore {
    pub fn open(path: PathBuf) -> rusqlite::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(Box::new(error)))?;
        }
        let connection = Connection::open(path)?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.execute_batch(
            "PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS schema_version (version INTEGER NOT NULL);
             INSERT INTO schema_version(version)
                 SELECT 1 WHERE NOT EXISTS (SELECT 1 FROM schema_version);
             CREATE TABLE IF NOT EXISTS intervals (
                 id INTEGER PRIMARY KEY,
                 start_unix INTEGER NOT NULL,
                 end_unix INTEGER NOT NULL,
                 position TEXT NOT NULL CHECK(position IN ('sitting', 'standing')),
                 is_open INTEGER NOT NULL DEFAULT 0,
                 CHECK(end_unix >= start_unix)
             );
             CREATE INDEX IF NOT EXISTS intervals_by_start ON intervals(start_unix);",
        )?;
        let version: i64 =
            connection.query_row("SELECT version FROM schema_version LIMIT 1", [], |row| {
                row.get(0)
            })?;
        if version == 1 {
            connection.execute_batch(
                "BEGIN IMMEDIATE;
                 CREATE TABLE goal_achievements (
                     date TEXT NOT NULL,
                     goal_minutes INTEGER NOT NULL CHECK(goal_minutes > 0),
                     achieved_at_unix INTEGER NOT NULL,
                     PRIMARY KEY(date, goal_minutes)
                 );
                 UPDATE schema_version SET version = 2;
                 COMMIT;",
            )?;
        } else if version != 2 {
            return Err(rusqlite::Error::InvalidQuery);
        }
        // An open row is bounded by its last checkpoint. It is never extended
        // across a process restart, so downtime and suspension are excluded.
        connection.execute("UPDATE intervals SET is_open = 0", [])?;
        Ok(Self { connection })
    }

    pub fn start_session(
        &mut self,
        position: DeskPosition,
        start_unix: i64,
    ) -> rusqlite::Result<i64> {
        self.connection.execute(
            "INSERT INTO intervals(start_unix, end_unix, position, is_open)
             VALUES (?1, ?1, ?2, 1)",
            params![start_unix, position.as_str()],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    pub fn checkpoint_session(&mut self, id: i64, end_unix: i64) -> rusqlite::Result<()> {
        self.connection.execute(
            "UPDATE intervals SET end_unix = MAX(start_unix, ?2)
             WHERE id = ?1 AND is_open = 1",
            params![id, end_unix],
        )?;
        Ok(())
    }

    pub fn finish_session(&mut self, id: i64, end_unix: i64) -> rusqlite::Result<()> {
        self.connection.execute(
            "UPDATE intervals SET end_unix = MAX(start_unix, ?2), is_open = 0
             WHERE id = ?1 AND is_open = 1",
            params![id, end_unix],
        )?;
        Ok(())
    }

    pub fn trim_after(&mut self, timestamp: i64) -> rusqlite::Result<()> {
        self.connection.execute(
            "UPDATE intervals SET end_unix = ?1
             WHERE is_open = 1 AND start_unix < ?1",
            [timestamp],
        )?;
        self.connection
            .execute("DELETE FROM intervals WHERE start_unix >= ?1", [timestamp])?;
        self.connection.execute(
            "UPDATE intervals SET end_unix = MAX(start_unix, ?1), is_open = 0
             WHERE end_unix > ?1",
            [timestamp],
        )?;
        self.connection
            .execute("UPDATE intervals SET is_open = 0 WHERE is_open = 1", [])?;
        self.reconcile_goal_achievements()?;
        Ok(())
    }

    pub fn record_interval(
        &mut self,
        position: DeskPosition,
        start_unix: i64,
        end_unix: i64,
    ) -> rusqlite::Result<()> {
        if end_unix <= start_unix {
            return Ok(());
        }
        self.connection.execute(
            "INSERT INTO intervals(start_unix, end_unix, position) VALUES (?1, ?2, ?3)",
            params![start_unix, end_unix, position.as_str()],
        )?;
        Ok(())
    }

    pub fn summary(&self, date: NaiveDate) -> rusqlite::Result<DailySummary> {
        let (start, end) = local_day_bounds(date);
        let mut statement = self.connection.prepare(
            "SELECT start_unix, end_unix, position FROM intervals
             WHERE start_unix < ?2 AND end_unix > ?1 ORDER BY start_unix",
        )?;
        let intervals = statement.query_map(params![start, end], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        let mut summary = DailySummary {
            date,
            ..DailySummary::default()
        };
        for interval in intervals {
            let (interval_start, interval_end, position) = interval?;
            let seconds = (interval_end.min(end) - interval_start.max(start)).max(0) as u64;
            match position.as_str() {
                "sitting" => {
                    summary.sitting_seconds += seconds;
                    summary.sitting_sessions += 1;
                }
                "standing" => {
                    summary.standing_seconds += seconds;
                    summary.standing_sessions += 1;
                }
                _ => unreachable!("database position constraint"),
            }
        }
        Ok(summary)
    }

    pub fn dates(&self, limit: usize) -> rusqlite::Result<Vec<NaiveDate>> {
        let mut statement = self.connection.prepare(
            "WITH RECURSIVE days(day, last_day) AS (
                 SELECT date(start_unix, 'unixepoch', 'localtime'),
                        date(end_unix - 1, 'unixepoch', 'localtime')
                 FROM intervals WHERE end_unix > start_unix
                 UNION ALL
                 SELECT date(day, '+1 day'), last_day FROM days WHERE day < last_day
             )
             SELECT DISTINCT day FROM days ORDER BY day DESC LIMIT ?1",
        )?;
        let dates = statement.query_map([limit as i64], |row| {
            let date: String = row.get(0)?;
            NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })?;
        dates.collect()
    }

    pub fn standing_goal_achieved_at(
        &self,
        date: NaiveDate,
        goal_minutes: u64,
    ) -> rusqlite::Result<Option<i64>> {
        let Some(goal_seconds) = goal_minutes.checked_mul(60).filter(|seconds| *seconds > 0) else {
            return Ok(None);
        };
        let (day_start, day_end) = local_day_bounds(date);
        let mut statement = self.connection.prepare(
            "SELECT start_unix, end_unix FROM intervals
             WHERE position = 'standing' AND start_unix < ?2 AND end_unix > ?1
             ORDER BY start_unix",
        )?;
        let intervals = statement.query_map(params![day_start, day_end], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut accumulated = 0u64;
        for interval in intervals {
            let (start, end) = interval?;
            let clipped_start = start.max(day_start);
            let seconds = (end.min(day_end) - clipped_start).max(0) as u64;
            if accumulated.saturating_add(seconds) >= goal_seconds {
                let offset = goal_seconds - accumulated;
                return Ok(Some(clipped_start.saturating_add(offset as i64)));
            }
            accumulated = accumulated.saturating_add(seconds);
        }
        Ok(None)
    }

    pub fn record_goal_achievement(
        &mut self,
        date: NaiveDate,
        goal_minutes: u64,
        achieved_at_unix: i64,
    ) -> rusqlite::Result<bool> {
        let changed = self.connection.execute(
            "INSERT OR IGNORE INTO goal_achievements(date, goal_minutes, achieved_at_unix)
             VALUES (?1, ?2, ?3)",
            params![date.to_string(), goal_minutes, achieved_at_unix],
        )?;
        Ok(changed == 1)
    }

    pub fn goal_achievements(&self) -> rusqlite::Result<Vec<StandingGoalAchievement>> {
        let mut statement = self.connection.prepare(
            "SELECT date, goal_minutes, achieved_at_unix
             FROM goal_achievements ORDER BY date DESC, goal_minutes",
        )?;
        let rows = statement.query_map([], |row| {
            let date: String = row.get(0)?;
            let date = NaiveDate::parse_from_str(&date, "%Y-%m-%d").map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            let goal_minutes: i64 = row.get(1)?;
            Ok(StandingGoalAchievement {
                date,
                goal_minutes: goal_minutes as u64,
                achieved_at_unix: row.get(2)?,
            })
        })?;
        rows.collect()
    }

    fn reconcile_goal_achievements(&mut self) -> rusqlite::Result<()> {
        for achievement in self.goal_achievements()? {
            match self.standing_goal_achieved_at(achievement.date, achievement.goal_minutes)? {
                Some(achieved_at) => {
                    self.connection.execute(
                        "UPDATE goal_achievements SET achieved_at_unix = ?3
                         WHERE date = ?1 AND goal_minutes = ?2",
                        params![
                            achievement.date.to_string(),
                            achievement.goal_minutes,
                            achieved_at
                        ],
                    )?;
                }
                None => {
                    self.connection.execute(
                        "DELETE FROM goal_achievements WHERE date = ?1 AND goal_minutes = ?2",
                        params![achievement.date.to_string(), achievement.goal_minutes],
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn clear(&mut self) -> rusqlite::Result<()> {
        self.connection.execute("DELETE FROM intervals", [])?;
        self.connection
            .execute("DELETE FROM goal_achievements", [])?;
        Ok(())
    }

    pub fn close_open_sessions(&mut self) -> rusqlite::Result<()> {
        self.connection
            .execute("UPDATE intervals SET is_open = 0", [])?;
        Ok(())
    }
}

pub fn default_history_path() -> io::Result<PathBuf> {
    crate::osal::default_history_path()
}

pub fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

fn local_day_bounds(date: NaiveDate) -> (i64, i64) {
    let midnight = |day: NaiveDate| {
        Local
            .from_local_datetime(&day.and_hms_opt(0, 0, 0).expect("valid midnight"))
            .earliest()
            .or_else(|| {
                Local
                    .from_local_datetime(&day.and_hms_opt(0, 0, 0).unwrap())
                    .latest()
            })
            .expect("local midnight exists")
            .timestamp()
    };
    (
        midnight(date),
        midnight(date.succ_opt().expect("date range")),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn store() -> HistoryStore {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        HistoryStore::open(std::env::temp_dir().join(format!(
            "deskeye-history-{}-{}-{}.sqlite3",
            std::process::id(),
            unix_now(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        )))
        .unwrap()
    }

    #[test]
    fn daily_summary_clips_intervals_to_local_midnight() {
        let mut store = store();
        let date = Local::now().date_naive();
        let (start, end) = local_day_bounds(date);
        store
            .record_interval(DeskPosition::Sitting, start - 100, start + 100)
            .unwrap();
        store
            .record_interval(DeskPosition::Standing, end - 200, end + 300)
            .unwrap();
        let summary = store.summary(date).unwrap();
        assert_eq!(summary.sitting_seconds, 100);
        assert_eq!(summary.standing_seconds, 200);
        assert_eq!(summary.standing_percent(), Some(67));
    }

    #[test]
    fn empty_summary_has_no_percentage_or_average() {
        let summary = store()
            .summary(NaiveDate::from_ymd_opt(2000, 1, 1).unwrap())
            .unwrap();
        assert_eq!(summary.standing_percent(), None);
        assert_eq!(summary.average_sitting_seconds(), None);
        assert_eq!(summary.average_standing_seconds(), None);
    }

    #[test]
    fn inactivity_trims_current_and_later_sessions_to_last_input() {
        let mut store = store();
        let date = Local::now().date_naive();
        let (start, _) = local_day_bounds(date);
        let sitting = store
            .start_session(DeskPosition::Sitting, start + 10)
            .unwrap();
        store.checkpoint_session(sitting, start + 60).unwrap();
        store
            .record_interval(DeskPosition::Standing, start + 100, start + 150)
            .unwrap();

        store.trim_after(start + 75).unwrap();
        let summary = store.summary(date).unwrap();
        assert_eq!(summary.sitting_seconds, 65);
        assert_eq!(summary.standing_seconds, 0);
        assert_eq!(summary.sitting_sessions, 1);
    }

    #[test]
    fn history_catalog_includes_each_local_day_spanned_by_a_session() {
        let mut store = store();
        let today = Local::now().date_naive();
        let (start, end) = local_day_bounds(today);
        store
            .record_interval(DeskPosition::Sitting, end - 60, end + 60)
            .unwrap();

        let dates = store.dates(10).unwrap();
        assert!(dates.contains(&today));
        assert!(dates.contains(&today.succ_opt().unwrap()));
        assert_eq!(store.summary(today).unwrap().sitting_seconds, 60);
        assert_eq!(
            store
                .summary(today.succ_opt().unwrap())
                .unwrap()
                .sitting_seconds,
            60
        );
        assert!(start < end);
    }

    #[test]
    fn standing_goal_time_accumulates_sessions_and_records_the_threshold_time() {
        let mut store = store();
        let date = Local::now().date_naive();
        let (start, _) = local_day_bounds(date);
        store
            .record_interval(DeskPosition::Standing, start + 10, start + 40)
            .unwrap();
        store
            .record_interval(DeskPosition::Sitting, start + 40, start + 50)
            .unwrap();
        store
            .record_interval(DeskPosition::Standing, start + 50, start + 100)
            .unwrap();

        assert_eq!(
            store.standing_goal_achieved_at(date, 1).unwrap(),
            Some(start + 80)
        );
        assert_eq!(store.standing_goal_achieved_at(date, 0).unwrap(), None);
        assert_eq!(store.standing_goal_achieved_at(date, 2).unwrap(), None);
    }

    #[test]
    fn goal_achievements_are_unique_and_trimmed_with_corrected_activity() {
        let mut store = store();
        let date = Local::now().date_naive();
        let (start, _) = local_day_bounds(date);
        store
            .record_interval(DeskPosition::Standing, start + 10, start + 130)
            .unwrap();
        let achieved_at = store.standing_goal_achieved_at(date, 1).unwrap().unwrap();
        assert!(store.record_goal_achievement(date, 1, achieved_at).unwrap());
        assert!(
            !store
                .record_goal_achievement(date, 1, achieved_at + 10)
                .unwrap()
        );
        assert_eq!(store.goal_achievements().unwrap().len(), 1);

        store.trim_after(start + 40).unwrap();
        assert!(store.goal_achievements().unwrap().is_empty());
    }

    #[test]
    fn opening_a_version_one_database_migrates_without_losing_intervals() {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "deskeye-history-migration-{}-{}-{}.sqlite3",
            std::process::id(),
            unix_now(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        {
            let legacy = Connection::open(&path).unwrap();
            legacy
                .execute_batch(
                    "CREATE TABLE schema_version (version INTEGER NOT NULL);
                     INSERT INTO schema_version VALUES (1);
                     CREATE TABLE intervals (
                         id INTEGER PRIMARY KEY,
                         start_unix INTEGER NOT NULL,
                         end_unix INTEGER NOT NULL,
                         position TEXT NOT NULL CHECK(position IN ('sitting', 'standing')),
                         is_open INTEGER NOT NULL DEFAULT 0,
                         CHECK(end_unix >= start_unix)
                     );
                     INSERT INTO intervals(start_unix, end_unix, position)
                         VALUES (100, 160, 'standing');",
                )
                .unwrap();
        }

        let migrated = HistoryStore::open(path.clone()).unwrap();
        let version: i64 = migrated
            .connection
            .query_row("SELECT version FROM schema_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, 2);
        assert_eq!(
            migrated
                .connection
                .query_row::<i64, _, _>(
                    "SELECT COUNT(*) FROM intervals WHERE start_unix = 100",
                    [],
                    |row| row.get(0),
                )
                .unwrap(),
            1
        );
    }
}
