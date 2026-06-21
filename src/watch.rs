//! The event loop: one screenshot in, one worker thread out.
//!
//! Everything here runs on a single thread, in order. That matters — the claim
//! bookkeeping below is only race-free because no two events are ever handled at
//! the same time.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    thread,
    time::Duration,
};

use notify::{Event, Result};

use crate::{index::Index, screenshot, source::Source, vault::Vault};

/// How often the loop wakes to notice a Ctrl+C while no events are arriving.
const SHUTDOWN_TICK: Duration = Duration::from_millis(200);

/// A count of screenshots filed since the watcher started.
///
/// Shared with whoever is watching the watcher. The menu bar app reads it on its
/// tick to know a capture landed — a counter rather than a flag because two
/// screenshots filed between two ticks must not read as one, and because a
/// number cannot be missed the way a flag that is set and cleared can.
///
/// Owned by the caller so a front end that does not care can pass one and ignore
/// it, which is what the CLI does.
pub type FiledCount = Arc<AtomicUsize>;

/// Handles filesystem events until the channel closes or Ctrl+C is pressed.
///
/// The receive is polled rather than blocked on: a blocking `recv` would sit
/// there until the next screenshot arrived, so Ctrl+C appeared to do nothing on
/// an idle watcher — which is most of the time.
pub fn run(
    vault: Arc<Vault>,
    index: Arc<Index>,
    event_rx: Receiver<Result<Event>>,
    filed: FiledCount,
) {
    let running = Arc::new(AtomicBool::new(true));
    {
        let running = Arc::clone(&running);
        let _ = ctrlc::set_handler(move || running.store(false, Ordering::SeqCst));
    }

    while running.load(Ordering::SeqCst) {
        match event_rx.recv_timeout(SHUTDOWN_TICK) {
            Ok(Ok(event)) => handle_event(&event, &vault, &index, &filed),

            // A failed event shouldn't kill a long-running watcher.
            Ok(Err(error)) => eprintln!("shotvault: watch error: {error}"),

            Err(RecvTimeoutError::Timeout) => {}
            // The watcher was dropped; nothing more is coming.
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    println!("\nstopped watching");
}

/// Claims one screenshot and hands it to a worker, or ignores the event.
///
/// Written as guard clauses rather than nesting: every early return here is a
/// reason this event is not a new screenshot to file.
fn handle_event(event: &Event, vault: &Arc<Vault>, index: &Arc<Index>, filed: &FiledCount) {
    let Some(screenshot_event) = screenshot::as_screenshot_event(event) else {
        return;
    };

    let Some(event_path) = screenshot_event.paths.first() else {
        return;
    };

    let screenshot_path = event_path.to_path_buf();

    // FSEvents repeats events for the same path while a file is being written,
    // so a path already in flight is the normal case, not an error.
    if !claim(vault, &screenshot_path) {
        return;
    }

    let source = Source::frontmost();

    spawn_worker(
        Arc::clone(vault),
        Arc::clone(index),
        screenshot_path,
        source,
        Arc::clone(filed),
    );
}

/// Whether this thread got the claim on `screenshot_path`.
///
/// `insert` reports `true` when the value was NOT already present, so `true`
/// means we got it and `false` means a worker already has it.
///
/// FSEvents flags are cumulative: once a file has been created, later events for
/// that path keep carrying the "created" bit, so one slow write arrives as dozens
/// of identical events. Without this, each would spawn its own worker onto the
/// same file.
fn claim(vault: &Vault, screenshot_path: &Path) -> bool {
    vault
        .paths_in_flight
        .lock()
        .unwrap()
        .insert(screenshot_path.to_path_buf())
}

/// Files one screenshot on its own thread, appending it to the index.
///
/// A thread each, because filing blocks for as long as the file takes to finish
/// being written — doing that inline would stall every event behind it.
fn spawn_worker(
    vault: Arc<Vault>,
    index: Arc<Index>,
    screenshot_path: PathBuf,
    source: Source,
    filed: FiledCount,
) {
    thread::spawn(move || {
        let Some(entry) = vault.file_screenshot(&screenshot_path, &source) else {
            return;
        };

        if let Err(error) = index.append(&entry) {
            eprintln!("Could not append {} to the index: {error}", entry.id);
            return;
        }

        // Bumped only after the entry is safely in the index, so a front end
        // that reacts by re-reading the index cannot beat the write it is
        // reacting to. `Release` pairs with the reader's `Acquire`.
        filed.fetch_add(1, Ordering::Release);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::sync::atomic::{AtomicUsize as Counter, Ordering};

    fn vault() -> (PathBuf, Vault) {
        static NEXT: Counter = Counter::new(0);
        let pictures = std::env::temp_dir().join(format!(
            "shotvault-watch-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let vault = Vault::new(pictures.clone(), Vec::new()).unwrap();
        (pictures, vault)
    }

    /// FSEvents flags are cumulative, so one slow write arrives as dozens of
    /// identical events. Only the first may spawn a worker.
    #[test]
    fn only_the_first_event_for_a_path_gets_the_claim() {
        let (pictures, vault) = vault();
        let path = Path::new("/Users/someone/Desktop/Screenshot.png");

        assert!(claim(&vault, path), "the first event should get it");
        assert!(!claim(&vault, path), "a repeat event must be turned away");
        assert!(!claim(&vault, path));

        std::fs::remove_dir_all(&pictures).unwrap();
    }

    #[test]
    fn different_paths_are_claimed_independently() {
        let (pictures, vault) = vault();

        assert!(claim(&vault, Path::new("/desktop/one.png")));
        assert!(claim(&vault, Path::new("/desktop/two.png")));

        std::fs::remove_dir_all(&pictures).unwrap();
    }

    /// A second screenshot saved to the same path later is a new screenshot, so
    /// releasing has to make the path claimable again.
    #[test]
    fn a_released_path_can_be_claimed_again() {
        let (pictures, vault) = vault();
        let path = Path::new("/Users/someone/Desktop/Screenshot.png");

        assert!(claim(&vault, path));
        vault.paths_in_flight.lock().unwrap().remove(path);
        assert!(claim(&vault, path));

        std::fs::remove_dir_all(&pictures).unwrap();
    }
}
