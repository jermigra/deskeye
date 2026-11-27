//! Local, privacy-preserving posture history.

use std::{env, io, path::PathBuf};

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
        if version != 1 {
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

    pub fn clear(&mut self) -> rusqlite::Result<()> {
        self.connection.execute("DELETE FROM intervals", [])?;
        Ok(())
    }

    pub fn close_open_sessions(&mut self) -> rusqlite::Result<()> {
        self.connection
            .execute("UPDATE intervals SET is_open = 0", [])?;
        Ok(())
    }
}

pub fn default_history_path() -> io::Result<PathBuf> {
    if let Some(data_home) = env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        return Ok(PathBuf::from(data_home).join("deskeye/history.sqlite3"));
    }
    env::var_os("HOME")
        .map(|home| PathBuf::from(home).join(".local/share/deskeye/history.sqlite3"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "set XDG_DATA_HOME or HOME"))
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
}
