use std::{
    fs::{self, File, OpenOptions},
    io,
    path::Path,
};

/// Holds the per-data-directory lock for the lifetime of the monitor service.
#[derive(Debug)]
pub(super) struct InstanceLock {
    _file: File,
}

impl InstanceLock {
    pub(super) fn acquire(history_path: &Path) -> io::Result<Self> {
        let data_dir = history_path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "history database path has no parent directory",
            )
        })?;
        fs::create_dir_all(data_dir)?;

        let lock_path = data_dir.join("instance.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)?;
        match file.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!(
                        "DeskEye is already running for data directory {}",
                        data_dir.display()
                    ),
                ));
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(io::Error::new(
                    error.kind(),
                    format!(
                        "could not acquire DeskEye instance lock at {}: {error}",
                        lock_path.display()
                    ),
                ));
            }
        }

        Ok(Self { _file: file })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT_DIRECTORY: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn rejects_a_second_instance_and_allows_restart_after_release() {
        let directory = std::env::temp_dir().join(format!(
            "deskeye-instance-lock-{}-{}",
            std::process::id(),
            NEXT_DIRECTORY.fetch_add(1, Ordering::Relaxed)
        ));
        let history_path = directory.join("history.sqlite3");
        let other_history_path = directory.join("another-history.sqlite3");

        let first = InstanceLock::acquire(&history_path).unwrap();
        let error = InstanceLock::acquire(&other_history_path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert!(error.to_string().contains("DeskEye is already running"));

        drop(first);
        let restarted = InstanceLock::acquire(&history_path).unwrap();
        drop(restarted);

        fs::remove_dir_all(directory).unwrap();
    }
}
