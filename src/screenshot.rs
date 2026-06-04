//! Recognising screenshots as they land, and knowing when they are safe to touch.
//!
//! Two jobs live here, both of them macOS-specific in ways that are not obvious:
//! deciding whether a filesystem event describes a screenshot at all, and
//! deciding whether the file behind it has finished being written.

use notify::{Event, EventKind};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

/// Returns the event if it describes a screenshot arriving, `None` otherwise.
///
/// Three rules, all of them learned the hard way from watching real events:
///
/// - **Kind.** macOS never creates a screenshot at its final path. `screencapture`
///   writes a temp file, then renames it into place, so the visible file only ever
///   announces itself as a rename — never as a create. Creates still matter for
///   files copied or dragged into the folder.
/// - **Extension.** Rejects the `.txt` of the world, and incidentally rejects the
///   temp file too, whose extension is `png-4AuJ` rather than `png`.
/// - **Hidden.** The rename happens in stages via `..name.png-XXXX` and `.name.png`.
///   Both are real events for real files; neither is the screenshot the user took.
pub fn as_screenshot_event(event: &Event) -> Option<&Event> {
    let is_create_or_rename = matches!(
        event.kind,
        EventKind::Create(notify::event::CreateKind::File)
            | EventKind::Modify(notify::event::ModifyKind::Name(
                notify::event::RenameMode::Any
            ))
    );
    let has_png_extension = event
        .paths
        .iter()
        .any(|path| path.extension().and_then(|ext| ext.to_str()) == Some("png"));

    let is_hidden = event.paths.iter().any(|path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name_str| name_str.starts_with("."))
    });

    if has_png_extension && is_create_or_rename && !is_hidden {
        Some(event)
    } else {
        None
    }
}

/// How long to keep waiting for a file to stop growing before giving up.
///
/// `info.md` asks for the work per file to be capped. Without this a file being
/// written forever — a long screen recording saved as a sequence, a network
/// volume stalling — holds a worker thread for the life of the process.
pub const MAX_SETTLE_WAIT: Duration = Duration::from_secs(60);

/// How long to pause after a file looks settled, before touching it.
///
/// A screenshot the user is mid-drag on cannot be detected from outside: a drag
/// takes no lock and changes no bytes. This is mitigation rather than a fix —
/// a short grace period means a file that is being dragged, renamed, or opened
/// right now is usually left alone long enough for that to finish.
pub const SETTLE_GRACE: Duration = Duration::from_millis(400);

/// Interval between size checks while waiting for a file to settle.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Blocks until the file stops growing, then returns its final size in bytes.
///
/// Returns `None` if the file cannot be read — which is a normal outcome, not an
/// error: a rename event can name the path a file moved *away* from, and a file
/// being polled can be deleted out from under us at any moment.
///
/// This exists because there is no "write complete" notification anywhere in
/// macOS. FSEvents reports that a file appeared, never that an application has
/// finished writing it, so the only way to tell is to watch the size stop
/// changing. It is a heuristic — a writer that stalls for longer than the poll
/// interval will be mistaken for a finished one.
///
/// Note this blocks the calling thread for as long as the file keeps growing,
/// with no upper bound.
pub fn wait_for_settled_size(path: &Path) -> Option<u64> {
    let deadline = std::time::Instant::now() + MAX_SETTLE_WAIT;
    let mut last_size = std::fs::metadata(path).ok()?.len();

    loop {
        std::thread::sleep(POLL_INTERVAL);

        // `?` on a failed read is the file having gone away: give up, don't
        // mistake it for a settled size.
        let current_size = std::fs::metadata(path).ok()?.len();

        if current_size == last_size {
            // Settled, as far as size goes. Pause before reporting it so a file
            // still being dragged or renamed has a moment to finish, then
            // confirm nothing changed during the pause.
            std::thread::sleep(SETTLE_GRACE);

            let after_grace = std::fs::metadata(path).ok()?.len();
            if after_grace == current_size {
                break Some(current_size);
            }

            last_size = after_grace;
            continue;
        }

        if std::time::Instant::now() >= deadline {
            eprintln!(
                "shotvault: {} is still changing after {} seconds; leaving it alone",
                path.display(),
                MAX_SETTLE_WAIT.as_secs()
            );
            return None;
        }

        last_size = current_size;
    }
}

/// The first unused name in `directory` for `stem.extension`, adding `-1`, `-2`
/// and so on until one is free.
///
/// Collisions are routine, not exotic: the stem carries a one-second timestamp, so
/// two screenshots in the same second ask for the same name. `fs::rename` replaces
/// its destination silently, so without this the earlier file is destroyed.
///
/// Checking and claiming are two steps, and another thread can act in the gap —
/// callers must serialise this together with the rename that follows it. See
/// [`crate::vault::Vault::name_lock`].
pub fn first_free_name(directory: &Path, stem: &str, extension: &str) -> io::Result<PathBuf> {
    let mut candidate = directory.join(format!("{stem}.{extension}"));
    let mut counter = 1;

    // `try_exists` rather than `exists`, which reports "false" both for "not there"
    // and for "couldn't tell" — a permissions error would read as a free name.
    while candidate.try_exists()? {
        candidate = directory.join(format!("{stem}-{counter}.{extension}"));
        counter += 1;
    }

    Ok(candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    use notify::event::{CreateKind, ModifyKind, RenameMode};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn event(kind: EventKind, name: &str) -> Event {
        Event::new(kind).add_path(PathBuf::from("/Users/someone/Desktop").join(name))
    }

    fn rename(name: &str) -> Event {
        event(EventKind::Modify(ModifyKind::Name(RenameMode::Any)), name)
    }

    fn create(name: &str) -> Event {
        event(EventKind::Create(CreateKind::File), name)
    }

    fn scratch() -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "shotvault-shot-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The only way a screenshot ever appears: `screencapture` writes a temp file
    /// and renames it into place, so the final path arrives as a rename.
    #[test]
    fn a_renamed_png_is_a_screenshot() {
        assert!(as_screenshot_event(&rename("Screenshot 2026-08-21 at 8.57.58 PM.png")).is_some());
    }

    /// Creates still matter for a file copied or dragged into the folder.
    #[test]
    fn a_created_png_is_a_screenshot_too() {
        assert!(as_screenshot_event(&create("pasted.png")).is_some());
    }

    #[test]
    fn other_file_types_are_not_screenshots() {
        assert!(as_screenshot_event(&rename("notes.txt")).is_none());
        assert!(as_screenshot_event(&create("archive.zip")).is_none());
    }

    /// The temp file `screencapture` writes has an extension like `png-4AuJ`,
    /// which must not match — it is renamed away moments later.
    #[test]
    fn the_temp_file_extension_is_not_png() {
        assert!(as_screenshot_event(&rename("Screenshot.png-4AuJ")).is_none());
    }

    /// The rename happens in stages through hidden intermediates. Both are real
    /// events for real files, and neither is the screenshot the user took.
    #[test]
    fn hidden_intermediates_are_ignored() {
        assert!(as_screenshot_event(&rename(".Screenshot.png")).is_none());
        assert!(as_screenshot_event(&rename("..Screenshot.png-4AuJ")).is_none());
    }

    #[test]
    fn unrelated_event_kinds_are_ignored() {
        assert!(
            as_screenshot_event(&event(
                EventKind::Remove(notify::event::RemoveKind::File),
                "shot.png"
            ))
            .is_none()
        );
        assert!(
            as_screenshot_event(&event(
                EventKind::Access(notify::event::AccessKind::Read),
                "shot.png"
            ))
            .is_none()
        );
    }

    #[test]
    fn a_free_name_is_used_as_is() {
        let dir = scratch();
        let name = first_free_name(&dir, "Safari-2026-08-21-205758", "png").unwrap();
        assert_eq!(name, dir.join("Safari-2026-08-21-205758.png"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The stem carries a one-second timestamp, so two screenshots in the same
    /// second ask for the same name. `fs::rename` would silently destroy the
    /// first one.
    #[test]
    fn a_taken_name_gets_a_counter() {
        let dir = scratch();
        let stem = "Safari-2026-08-21-205758";

        std::fs::write(dir.join(format!("{stem}.png")), b"first").unwrap();
        assert_eq!(
            first_free_name(&dir, stem, "png").unwrap(),
            dir.join(format!("{stem}-1.png"))
        );

        std::fs::write(dir.join(format!("{stem}-1.png")), b"second").unwrap();
        assert_eq!(
            first_free_name(&dir, stem, "png").unwrap(),
            dir.join(format!("{stem}-2.png"))
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_extension_is_kept_when_counting() {
        let dir = scratch();
        std::fs::write(dir.join("shot.jpg"), b"x").unwrap();
        assert_eq!(
            first_free_name(&dir, "shot", "jpg").unwrap(),
            dir.join("shot-1.jpg")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file that is not being written to settles on the first check.
    #[test]
    fn a_file_that_is_not_changing_settles_at_its_size() {
        let dir = scratch();
        let path = dir.join("still.png");
        std::fs::write(&path, b"0123456789").unwrap();

        assert_eq!(wait_for_settled_size(&path), Some(10));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A rename event can name the path a file moved *away* from, so a missing
    /// file is an ordinary outcome rather than an error.
    #[test]
    fn a_missing_file_never_settles() {
        let dir = scratch();
        assert_eq!(wait_for_settled_size(&dir.join("gone.png")), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The grace period exists so a file still being written is not mistaken for
    /// a finished one; growth during it must restart the wait, not end it.
    #[test]
    fn a_file_still_growing_is_not_reported_as_settled() {
        let dir = scratch();
        let path = dir.join("growing.png");
        std::fs::write(&path, b"start").unwrap();

        let writer = {
            let path = path.clone();
            std::thread::spawn(move || {
                for _ in 0..4 {
                    std::thread::sleep(Duration::from_millis(150));
                    let mut file = std::fs::OpenOptions::new()
                        .append(true)
                        .open(&path)
                        .unwrap();
                    std::io::Write::write_all(&mut file, b"more").unwrap();
                }
            })
        };

        let settled = wait_for_settled_size(&path);
        writer.join().unwrap();

        // Whatever it reports, it must not be the size from before the writes.
        assert_eq!(settled, Some(std::fs::metadata(&path).unwrap().len()));
        assert!(
            settled.unwrap() > 5,
            "should not have settled on the initial size"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
