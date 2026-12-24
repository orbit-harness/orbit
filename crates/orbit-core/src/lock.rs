use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::OrbitError;
use crate::root::safe_relative_path;

pub const LOCKS_DIR: &str = ".orbit/.locks";

/// Cross-platform persistent advisory file lock using Rust 1.89+ `File::try_lock()`.
///
/// Lock files live under `.orbit/.locks/<sha256>.lock` and are NEVER unlinked,
/// preserving identical coordination safety guarantees as `coord_lib/store.py`
/// on Unix (`flock`/record locks) and Windows (`LockFileEx`).
pub struct AdvisoryLock {
    _file: File,
}

impl AdvisoryLock {
    pub fn acquire(root: &Path, target_name: &str, timeout_secs: f64) -> Result<Self, OrbitError> {
        if !timeout_secs.is_finite() || !(0.0..=30.0).contains(&timeout_secs) {
            return Err(OrbitError::invalid(
                "lock timeout must be between 0 and 30 seconds",
            ));
        }

        let mut hasher = Sha256::new();
        hasher.update(target_name.as_bytes());
        let key = format!("{:x}", hasher.finalize());
        let rel = format!("{LOCKS_DIR}/{key}.lock");
        let lock_path = safe_relative_path(root, &rel, true)?;

        let mut open = OpenOptions::new();
        open.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600).custom_flags(libc_o_nofollow());
        }
        let file = open.open(&lock_path)?;

        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let meta = file.metadata()?;
            if !meta.is_file() || meta.nlink() != 1 {
                return Err(OrbitError::invalid("unsafe lock file"));
            }
        }

        let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs);
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(OrbitError::lock_busy("coordination lock busy; retry later"));
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                Err(TryLockError::Error(err)) => return Err(OrbitError::from(err)),
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn libc_o_nofollow() -> i32 {
    0x20000
}

#[cfg(target_os = "macos")]
fn libc_o_nofollow() -> i32 {
    0x0100
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn libc_o_nofollow() -> i32 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn lock_blocks_concurrent_writer_with_exit_4() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("orbit-lock-test-{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        let root = fs::canonicalize(&dir).unwrap();

        let _guard = AdvisoryLock::acquire(&root, ".orbit/tasks/demo/state.md", 1.0).unwrap();
        let err = AdvisoryLock::acquire(&root, ".orbit/tasks/demo/state.md", 0.05)
            .err()
            .expect("second lock must fail while held");
        assert_eq!(err.code, 4);

        drop(_guard);
        let _guard2 = AdvisoryLock::acquire(&root, ".orbit/tasks/demo/state.md", 0.5).unwrap();

        let _ = fs::remove_dir_all(&root);
    }
}
