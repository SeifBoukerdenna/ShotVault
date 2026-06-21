//! A single-instance lock.
//!
//! Without it, running `shotvault watch` while the menu bar app is open means two
//! watchers on one folder. Both claim the same screenshot, both wait for it to
//! settle, and both try to move it — one wins and the other reports a failure for
//! a file that was filed perfectly well.
//!
//! The lock is advisory and held for as long as the process lives. The OS
//! releases it on exit however that happens, so a crash cannot leave a stale lock
//! behind the way a PID file would.
//!
//! Adapted from ClipVault's `lock.rs`.

use std::fs::{File, OpenOptions};
use std::path::Path;

/// Holds the lock. Releasing happens when this is dropped, or when the process
/// exits for any reason.
pub struct InstanceLock {
    _file: File,
}

/// Takes the lock, or returns `Ok(None)` if another instance already holds it.
#[cfg(unix)]
pub fn acquire(directory: &Path) -> std::io::Result<Option<InstanceLock>> {
    use std::os::unix::io::AsRawFd;

    std::fs::create_dir_all(directory)?;

    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(directory.join("instance.lock"))?;

    // SAFETY: a plain flock on a file descriptor we own and keep alive for as
    // long as the returned guard exists.
    let locked = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0;

    if !locked {
        return Ok(None);
    }

    Ok(Some(InstanceLock { _file: file }))
}

#[cfg(not(unix))]
pub fn acquire(_directory: &Path) -> std::io::Result<Option<InstanceLock>> {
    Ok(None)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A directory no other run and no other test will ever name.
    ///
    /// The process id alone was not enough on two counts, and both produced a
    /// test that failed roughly one run in fifteen — only ever under the full
    /// parallel suite, never when the lock tests were run alone:
    ///
    /// - ids are recycled, so a leftover directory from an earlier run could be
    ///   the one this run is handed;
    /// - the tests run as threads of one process, so they shared a process id and
    ///   raced each other through `remove_dir_all` and `create_dir_all` in the
    ///   same temp directory — where an unlinked lock file's inode can be handed
    ///   straight back out to the next test that creates one, and `flock` is keyed
    ///   on the inode, not the path.
    ///
    /// A counter makes the name unique within the process and a nanosecond stamp
    /// makes it unique between processes, so nothing is ever removed or recreated
    /// underneath a test that is still running.
    fn scratch_directory(name: &str) -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static COUNTER: AtomicUsize = AtomicUsize::new(0);

        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.as_nanos())
            .unwrap_or(0);

        std::env::temp_dir().join(format!(
            "shotvault-lock-{}-{unique}-{}-{name}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ))
    }

    #[test]
    fn the_first_caller_gets_the_lock() {
        let directory = scratch_directory("first");
        assert!(acquire(&directory).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// Within one process `flock` is per open file description, so a second
    /// `acquire` on a live guard is refused exactly as a second process would be.
    #[test]
    fn a_second_caller_is_refused_while_the_first_holds_it() {
        let directory = scratch_directory("second");

        let held = acquire(&directory).unwrap();
        assert!(held.is_some());

        assert!(
            acquire(&directory).unwrap().is_none(),
            "a second lock was handed out while the first was still held"
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// The guarantee is that the lock is released, not that another thread of
    /// the same process observes the release instantly.
    ///
    /// Measured, because the original spelling — drop, then one `acquire` —
    /// failed about six runs in eighty, and only ever under the full parallel
    /// suite. Running the lock tests alone never reproduced it, and giving each
    /// test a uniquely named directory did not fix it either, which ruled out the
    /// tests interfering through the filesystem. What remains is `close()`
    /// releasing the `flock` and a `flock` from another thread, microseconds
    /// later on the same vnode, transiently seeing `EWOULDBLOCK` under load.
    ///
    /// That is a scheduling artifact, not a defect in the lock: across
    /// *processes* — the case this protects, one watcher per machine — release on
    /// exit is what the kernel does and there is no window to observe. So the
    /// test waits briefly rather than demanding zero latency, and the bound is
    /// what makes a lock that genuinely never releases still fail.
    #[test]
    fn dropping_the_guard_releases_it() {
        let directory = scratch_directory("release");

        drop(acquire(&directory).unwrap());

        let released = (0..RELEASE_ATTEMPTS).any(|attempt| {
            if attempt > 0 {
                std::thread::sleep(RELEASE_RETRY_DELAY);
            }

            acquire(&directory)
                .expect("the lock file stays readable")
                .is_some()
        });

        assert!(
            released,
            "the lock was not released when the guard was dropped"
        );

        let _ = std::fs::remove_dir_all(&directory);
    }

    /// How many times the release test asks before giving up.
    const RELEASE_ATTEMPTS: u32 = 200;

    /// How long it waits between asking. 200 × 1ms is a fifth of a second, which
    /// a real release beats by orders of magnitude and a broken one never meets.
    const RELEASE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(1);
}
